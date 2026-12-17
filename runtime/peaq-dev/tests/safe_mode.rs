//! Safe mode / tx pause behaviour of the peaq-dev runtime.

use cumulus_primitives_core::{AggregateMessageOrigin, ParaId};
use frame_support::{
	assert_noop, assert_ok,
	dispatch::GetDispatchInfo,
	traits::{Contains, Hooks, PalletInfo, QueuePausedQuery},
	weights::Weight,
};
use pallet_evm::AddressMapping;
use parity_scale_codec::Encode;
use peaq_dev_runtime::{
	self as runtime, AccountId, Balances, Executive, Runtime, RuntimeCall, RuntimeEvent,
	RuntimeOrigin, SafeMode, SafeModePauseList, System, TxPause, UncheckedExtrinsic,
};
use sp_core::{ecdsa, Pair, H160, H256, U256};
use sp_runtime::{
	traits::{Block as BlockT, Dispatchable, Header as HeaderT, Keccak256},
	BuildStorage, Digest, DigestItem, DispatchError, MultiAddress,
};

// Spec D2 / D19 values, written out on purpose so a config change has to update the spec too.
const ENTER_BLOCKS: u32 = 14_400;
const PAUSE_LIST_ENTER_BLOCKS: u32 = 1_200;
const EXTEND_BLOCKS: u32 = 14_400;

fn alice() -> AccountId {
	AccountId::from([1u8; 32])
}
fn bob() -> AccountId {
	AccountId::from([2u8; 32])
}
fn charlie() -> AccountId {
	AccountId::from([3u8; 32])
}

fn new_test_ext() -> sp_io::TestExternalities {
	let mut t = frame_system::GenesisConfig::<Runtime>::default().build_storage().unwrap();
	pallet_balances::GenesisConfig::<Runtime> {
		balances: vec![(alice(), 1 << 100), (bob(), 1 << 100), (charlie(), 1 << 100)],
		..Default::default()
	}
	.assimilate_storage(&mut t)
	.unwrap();
	pallet_sudo::GenesisConfig::<Runtime> { key: Some(alice()) }
		.assimilate_storage(&mut t)
		.unwrap();
	let mut ext = sp_io::TestExternalities::new(t);
	ext.execute_with(|| System::set_block_number(1));
	ext
}

fn filter(call: &RuntimeCall) -> bool {
	<Runtime as frame_system::Config>::BaseCallFilter::contains(call)
}

// BaseFilter refuses some calls whatever the mode (Contracts, EVM call, create and create2), so
// the combined filter cannot show what safe mode or tx pause does with them. These ask the
// pallet alone.
fn safe_mode_filter(call: &RuntimeCall) -> bool {
	<SafeMode as Contains<RuntimeCall>>::contains(call)
}

fn tx_pause_filter(call: &RuntimeCall) -> bool {
	<TxPause as Contains<RuntimeCall>>::contains(call)
}

fn remark() -> RuntimeCall {
	RuntimeCall::System(frame_system::Call::remark { remark: vec![] })
}

/// The call that would let whoever holds a pause list key move the place to a fresh key.
fn change_key() -> RuntimeCall {
	RuntimeCall::SafeModePauseList(pallet_membership::Call::change_key {
		new: MultiAddress::Id(charlie()),
	})
}

fn transfer_keep_alive(to: AccountId) -> RuntimeCall {
	RuntimeCall::Balances(pallet_balances::Call::transfer_keep_alive {
		dest: MultiAddress::Id(to),
		value: 1_000,
	})
}

fn call_name(pallet: &str, call: &str) -> pallet_tx_pause::RuntimeCallNameOf<Runtime> {
	(pallet.as_bytes().to_vec().try_into().unwrap(), call.as_bytes().to_vec().try_into().unwrap())
}

const EVM_CALL_NAMES: [(&str, &str); 5] = [
	("Ethereum", "transact"),
	("EVM", "call"),
	("EVM", "create"),
	("EVM", "create2"),
	("EVM", "withdraw"),
];

fn evm_calls() -> Vec<RuntimeCall> {
	let source = H160::repeat_byte(0x11);
	vec![
		RuntimeCall::Ethereum(pallet_ethereum::Call::transact {
			transaction: signed_legacy_tx(&eth_key(), H160::repeat_byte(0x22), 0),
		}),
		RuntimeCall::EVM(pallet_evm::Call::call {
			source,
			target: H160::repeat_byte(0x22),
			input: vec![],
			value: U256::zero(),
			gas_limit: 21_000,
			max_fee_per_gas: U256::zero(),
			max_priority_fee_per_gas: None,
			nonce: None,
			access_list: vec![],
		}),
		RuntimeCall::EVM(pallet_evm::Call::create {
			source,
			init: vec![],
			value: U256::zero(),
			gas_limit: 21_000,
			max_fee_per_gas: U256::zero(),
			max_priority_fee_per_gas: None,
			nonce: None,
			access_list: vec![],
		}),
		RuntimeCall::EVM(pallet_evm::Call::create2 {
			source,
			init: vec![],
			salt: H256::zero(),
			value: U256::zero(),
			gas_limit: 21_000,
			max_fee_per_gas: U256::zero(),
			max_priority_fee_per_gas: None,
			nonce: None,
			access_list: vec![],
		}),
		RuntimeCall::EVM(pallet_evm::Call::withdraw { address: source, value: 0 }),
	]
}

/// Calls that must keep working while safe mode is on.
fn safe_mode_allowed_calls() -> Vec<RuntimeCall> {
	vec![
		remark(),
		RuntimeCall::Timestamp(pallet_timestamp::Call::set { now: 0 }),
		RuntimeCall::ParachainSystem(
			cumulus_pallet_parachain_system::Call::sudo_send_upward_message { message: vec![] },
		),
		RuntimeCall::Sudo(pallet_sudo::Call::sudo { call: Box::new(remark()) }),
		RuntimeCall::Multisig(pallet_multisig::Call::as_multi_threshold_1 {
			other_signatories: vec![bob()],
			call: Box::new(remark()),
		}),
		RuntimeCall::TxPause(pallet_tx_pause::Call::pause {
			full_name: call_name("Balances", "transfer_keep_alive"),
		}),
		RuntimeCall::SafeMode(pallet_safe_mode::Call::force_exit {}),
	]
}

/// Calls that safe mode must stop.
fn safe_mode_blocked_calls() -> Vec<RuntimeCall> {
	let mut calls = vec![
		transfer_keep_alive(bob()),
		RuntimeCall::Council(pallet_collective::Call::propose {
			threshold: 1,
			proposal: Box::new(remark()),
			length_bound: 100,
		}),
		RuntimeCall::Utility(pallet_utility::Call::batch { calls: vec![] }),
		RuntimeCall::PolkadotXcm(pallet_xcm::Call::transfer_assets {
			dest: Box::new(xcm::latest::Location::parent().into()),
			beneficiary: Box::new(xcm::latest::Location::parent().into()),
			assets: Box::new(xcm::latest::Assets::new().into()),
			fee_asset_item: 0,
			weight_limit: xcm::latest::WeightLimit::Unlimited,
		}),
		RuntimeCall::Contracts(pallet_contracts::Call::call {
			dest: MultiAddress::Id(bob()),
			value: 0,
			gas_limit: Weight::zero(),
			storage_deposit_limit: None,
			data: vec![],
		}),
	];
	calls.extend(evm_calls());
	calls
}

fn eth_key() -> ecdsa::Pair {
	ecdsa::Pair::from_seed(&[7u8; 32])
}

fn eth_address(key: &ecdsa::Pair) -> H160 {
	let msg = [0u8; 32];
	let sig = key.sign_prehashed(&msg);
	let pubkey = sp_io::crypto::secp256k1_ecdsa_recover(&sig.0, &msg).ok().expect("recoverable");
	H160::from(H256::from(<Keccak256 as sp_runtime::traits::Hash>::hash(&pubkey).0))
}

fn signed_legacy_tx(key: &ecdsa::Pair, to: H160, value: u128) -> pallet_ethereum::Transaction {
	let msg = ethereum::LegacyTransactionMessage {
		nonce: U256::zero(),
		gas_price: U256::from(1_000_000_000_000u64),
		gas_limit: U256::from(100_000u64),
		action: ethereum::TransactionAction::Call(to),
		value: U256::from(value),
		input: vec![],
		chain_id: Some(runtime::EvmChainId::get()),
	};
	let sig = key.sign_prehashed(&msg.hash().0);
	let v = sig.0[64] as u64 + 35 + runtime::EvmChainId::get() * 2;
	let signature = ethereum::TransactionSignature::new(
		v,
		H256::from_slice(&sig.0[0..32]),
		H256::from_slice(&sig.0[32..64]),
	)
	.unwrap();
	ethereum::TransactionV2::Legacy(ethereum::LegacyTransaction {
		nonce: msg.nonce,
		gas_price: msg.gas_price,
		gas_limit: msg.gas_limit,
		action: msg.action,
		value: msg.value,
		input: msg.input,
		signature,
	})
}

macro_rules! assert_pallet_indices {
	($($pallet:ident => $index:expr),* $(,)?) => {
		$(
			assert_eq!(
				<Runtime as frame_system::Config>::PalletInfo::index::<runtime::$pallet>(),
				Some($index),
				stringify!($pallet),
			);
		)*
	};
}

// AC2
#[test]
fn pallet_indices_are_stable() {
	assert_pallet_indices!(
		System => 0,
		RandomnessCollectiveFlip => 1,
		Timestamp => 2,
		Aura => 3,
		Balances => 4,
		TransactionPayment => 5,
		Sudo => 6,
		Contracts => 7,
		Utility => 8,
		Treasury => 9,
		Council => 10,
		Ethereum => 11,
		EVM => 12,
		BaseFee => 14,
		InflationManager => 15,
		Authorship => 20,
		Session => 21,
		AuraExt => 22,
		ParachainStaking => 23,
		ParachainSystem => 24,
		ParachainInfo => 25,
		BlockReward => 26,
		Scheduler => 27,
		Preimage => 28,
		XcmpQueue => 30,
		PolkadotXcm => 31,
		CumulusXcm => 32,
		XTokens => 36,
		ZenlinkProtocol => 38,
		Assets => 39,
		XcAssetConfig => 40,
		AddressUnification => 41,
		MessageQueue => 42,
		Vesting => 50,
		SafeMode => 51,
		TxPause => 52,
		SafeModePauseList => 53,
		PeaqDid => 100,
		Transaction => 101,
		Multisig => 102,
		PeaqRbac => 103,
		PeaqStorage => 104,
		PeaqMor => 105,
	);
}

// AC3
#[test]
fn safe_mode_filters_everything_but_the_whitelist() {
	new_test_ext().execute_with(|| {
		let allowed = safe_mode_allowed_calls();
		let blocked = safe_mode_blocked_calls();
		for call in &allowed {
			assert!(filter(call), "should pass before safe mode: {call:?}");
		}
		for call in &blocked {
			assert!(safe_mode_filter(call), "should pass before safe mode: {call:?}");
		}

		assert_ok!(SafeMode::force_enter(RuntimeOrigin::root()));
		for call in &allowed {
			assert!(filter(call), "should pass in safe mode: {call:?}");
		}
		for call in &blocked {
			assert!(!safe_mode_filter(call), "should be blocked in safe mode: {call:?}");
			assert!(!filter(call), "should be blocked in safe mode: {call:?}");
		}

		assert_ok!(SafeMode::force_exit(RuntimeOrigin::root()));
		for call in &allowed {
			assert!(filter(call), "should pass after safe mode: {call:?}");
		}
		for call in &blocked {
			assert!(safe_mode_filter(call), "should pass after safe mode: {call:?}");
		}
	});
}

// AC3b
#[test]
fn base_filter_still_restricts_asset_creation() {
	new_test_ext().execute_with(|| {
		let create = |id| {
			RuntimeCall::Assets(pallet_assets::Call::create {
				id,
				admin: MultiAddress::Id(alice()),
				min_balance: 1,
			})
		};
		assert!(!filter(&create(0)), "native asset id must stay blocked");
		assert!(filter(&create(1)));
	});
}

// AC4
#[test]
fn force_enter_and_extend_use_configured_durations() {
	new_test_ext().execute_with(|| {
		assert_ok!(SafeMode::force_enter(RuntimeOrigin::root()));
		assert_eq!(pallet_safe_mode::EnteredUntil::<Runtime>::get(), Some(1 + ENTER_BLOCKS));

		assert_ok!(SafeMode::force_extend(RuntimeOrigin::root()));
		assert_eq!(
			pallet_safe_mode::EnteredUntil::<Runtime>::get(),
			Some(1 + ENTER_BLOCKS + EXTEND_BLOCKS)
		);

		assert_ok!(SafeMode::force_extend(RuntimeOrigin::root()));
		assert_eq!(
			pallet_safe_mode::EnteredUntil::<Runtime>::get(),
			Some(1 + ENTER_BLOCKS + 2 * EXTEND_BLOCKS)
		);
	});
}

// AC5
#[test]
fn only_root_can_toggle() {
	new_test_ext().execute_with(|| {
		let signed = || RuntimeOrigin::signed(alice());
		let name = call_name("Balances", "transfer_keep_alive");

		assert_noop!(SafeMode::force_enter(signed()), DispatchError::BadOrigin);
		assert_noop!(TxPause::pause(signed(), name.clone()), DispatchError::BadOrigin);

		assert_ok!(SafeMode::force_enter(RuntimeOrigin::root()));
		assert_ok!(TxPause::pause(RuntimeOrigin::root(), name.clone()));

		assert_noop!(SafeMode::force_extend(signed()), DispatchError::BadOrigin);
		assert_noop!(SafeMode::force_exit(signed()), DispatchError::BadOrigin);
		assert_noop!(TxPause::unpause(signed(), name), DispatchError::BadOrigin);
	});

	new_test_ext().execute_with(|| {
		assert_noop!(
			SafeMode::enter(RuntimeOrigin::signed(alice())),
			pallet_safe_mode::Error::<Runtime>::NotConfigured
		);
		assert_ok!(SafeMode::force_enter(RuntimeOrigin::root()));
		assert_noop!(
			SafeMode::extend(RuntimeOrigin::signed(alice())),
			pallet_safe_mode::Error::<Runtime>::NotConfigured
		);
	});
}

// AC6
#[test]
fn safe_mode_exits_after_entered_until() {
	new_test_ext().execute_with(|| {
		assert_ok!(SafeMode::force_enter(RuntimeOrigin::root()));
		let until = 1 + ENTER_BLOCKS;

		System::set_block_number(until);
		SafeMode::on_initialize(until);
		assert!(SafeMode::is_entered());

		System::set_block_number(until + 1);
		SafeMode::on_initialize(until + 1);
		assert!(!SafeMode::is_entered());
		System::assert_has_event(RuntimeEvent::SafeMode(pallet_safe_mode::Event::Exited {
			reason: pallet_safe_mode::ExitReason::Timeout,
		}));
	});
}

// AC7
#[test]
fn root_and_sudo_keep_working_in_safe_mode() {
	new_test_ext().execute_with(|| {
		assert_ok!(SafeMode::force_enter(RuntimeOrigin::root()));

		assert_ok!(RuntimeCall::Balances(pallet_balances::Call::force_set_balance {
			who: MultiAddress::Id(charlie()),
			new_free: 42 << 60,
		})
		.dispatch(RuntimeOrigin::root()));
		assert_eq!(Balances::free_balance(charlie()), 42 << 60);

		// The inner Balances call is not whitelisted; sudo dispatches it as Root.
		assert_ok!(RuntimeCall::Sudo(pallet_sudo::Call::sudo {
			call: Box::new(RuntimeCall::Balances(pallet_balances::Call::force_set_balance {
				who: MultiAddress::Id(bob()),
				new_free: 7 << 60,
			})),
		})
		.dispatch(RuntimeOrigin::signed(alice())));
		System::assert_has_event(RuntimeEvent::Sudo(pallet_sudo::Event::Sudid {
			sudo_result: Ok(()),
		}));
		assert_eq!(Balances::free_balance(bob()), 7 << 60);
	});
}

// AC8
#[test]
fn tx_pause_stops_only_paused_calls() {
	new_test_ext().execute_with(|| {
		for (pallet, call) in EVM_CALL_NAMES {
			assert_ok!(TxPause::pause(RuntimeOrigin::root(), call_name(pallet, call)));
		}
		for call in evm_calls() {
			assert!(!tx_pause_filter(&call), "should be paused: {call:?}");
		}
		assert!(filter(&transfer_keep_alive(bob())));

		assert_noop!(
			TxPause::pause(RuntimeOrigin::root(), call_name("Sudo", "sudo")),
			pallet_tx_pause::Error::<Runtime>::Unpausable
		);
	});
}

// AC8: every whitelisted pallet is unpausable; names come from the runtime so a rename or typo
// in the byte-string whitelist fails here.
#[test]
fn whitelisted_pallets_cannot_be_paused() {
	new_test_ext().execute_with(|| {
		macro_rules! pallet_name {
			($pallet:ident) => {
				<Runtime as frame_system::Config>::PalletInfo::name::<runtime::$pallet>().unwrap()
			};
		}
		for pallet in [
			pallet_name!(System),
			pallet_name!(Timestamp),
			pallet_name!(ParachainSystem),
			pallet_name!(Sudo),
			pallet_name!(Multisig),
			pallet_name!(SafeMode),
			pallet_name!(TxPause),
		] {
			assert_noop!(
				TxPause::pause(RuntimeOrigin::root(), call_name(pallet, "any_call")),
				pallet_tx_pause::Error::<Runtime>::Unpausable
			);
		}
	});
}

// AC9
#[test]
fn safe_mode_pauses_every_message_queue() {
	new_test_ext().execute_with(|| {
		type Query = <Runtime as pallet_message_queue::Config>::QueuePausedQuery;
		let origins = [
			AggregateMessageOrigin::Here,
			AggregateMessageOrigin::Parent,
			AggregateMessageOrigin::Sibling(ParaId::from(2000)),
		];
		for origin in &origins {
			assert!(!Query::is_paused(origin), "{origin:?}");
		}

		assert_ok!(SafeMode::force_enter(RuntimeOrigin::root()));
		for origin in &origins {
			assert!(Query::is_paused(origin), "{origin:?}");
		}

		assert_ok!(SafeMode::force_exit(RuntimeOrigin::root()));
		for origin in &origins {
			assert!(!Query::is_paused(origin), "{origin:?}");
		}
	});
}

// AC10
#[test]
fn multisig_cannot_bypass_safe_mode() {
	new_test_ext().execute_with(|| {
		assert_ok!(SafeMode::force_enter(RuntimeOrigin::root()));

		let wrap = |call| {
			RuntimeCall::Multisig(pallet_multisig::Call::as_multi_threshold_1 {
				other_signatories: vec![bob()],
				call: Box::new(call),
			})
		};

		let err = wrap(transfer_keep_alive(bob()))
			.dispatch(RuntimeOrigin::signed(charlie()))
			.unwrap_err();
		assert_eq!(err.error, frame_system::Error::<Runtime>::CallFiltered.into());

		let err = wrap(RuntimeCall::Sudo(pallet_sudo::Call::sudo { call: Box::new(remark()) }))
			.dispatch(RuntimeOrigin::signed(charlie()))
			.unwrap_err();
		assert_eq!(err.error, pallet_sudo::Error::<Runtime>::RequireSudo.into());
	});
}

/// Runs `call` as `Sudo.sudo` through a 2-of-3 multisig of alice, bob and charlie:
/// alice opens it, bob approves and executes it.
fn sudo_via_multisig(call: RuntimeCall) {
	let sudo_call = RuntimeCall::Sudo(pallet_sudo::Call::sudo { call: Box::new(call) });
	let max_weight = sudo_call.get_dispatch_info().call_weight;
	let as_multi = |maybe_timepoint, other_signatories| {
		RuntimeCall::Multisig(pallet_multisig::Call::as_multi {
			threshold: 2,
			other_signatories,
			maybe_timepoint,
			call: Box::new(sudo_call.clone()),
			max_weight,
		})
	};

	assert_ok!(as_multi(None, vec![bob(), charlie()]).dispatch(RuntimeOrigin::signed(alice())));
	// Both approvals land in the same block, so the opening timepoint is the current one.
	let timepoint = pallet_multisig::Pallet::<Runtime>::timepoint();
	assert_ok!(
		as_multi(Some(timepoint), vec![alice(), charlie()]).dispatch(RuntimeOrigin::signed(bob()))
	);
}

// AC7 + AC10 on the live setup, where the sudo key is a multisig.
#[test]
fn sudo_multisig_can_enter_and_exit_safe_mode() {
	new_test_ext().execute_with(|| {
		let multisig =
			pallet_multisig::Pallet::<Runtime>::multi_account_id(&[alice(), bob(), charlie()], 2);
		assert_ok!(pallet_sudo::Pallet::<Runtime>::set_key(
			RuntimeOrigin::signed(alice()),
			MultiAddress::Id(multisig),
		));

		sudo_via_multisig(RuntimeCall::SafeMode(pallet_safe_mode::Call::force_enter {}));
		assert_eq!(pallet_safe_mode::EnteredUntil::<Runtime>::get(), Some(1 + ENTER_BLOCKS));

		// Every signer's call now goes through the safe mode filter.
		sudo_via_multisig(RuntimeCall::SafeMode(pallet_safe_mode::Call::force_exit {}));
		assert_eq!(pallet_safe_mode::EnteredUntil::<Runtime>::get(), None);
	});
}

// AC13
#[test]
fn toggles_emit_events() {
	new_test_ext().execute_with(|| {
		let until = 1 + ENTER_BLOCKS;
		assert_ok!(SafeMode::force_enter(RuntimeOrigin::root()));
		System::assert_has_event(RuntimeEvent::SafeMode(pallet_safe_mode::Event::Entered {
			until,
		}));

		assert_ok!(SafeMode::force_extend(RuntimeOrigin::root()));
		System::assert_has_event(RuntimeEvent::SafeMode(pallet_safe_mode::Event::Extended {
			until: until + EXTEND_BLOCKS,
		}));

		assert_ok!(SafeMode::force_exit(RuntimeOrigin::root()));
		System::assert_has_event(RuntimeEvent::SafeMode(pallet_safe_mode::Event::Exited {
			reason: pallet_safe_mode::ExitReason::Force,
		}));

		let name = call_name("EVM", "call");
		assert_ok!(TxPause::pause(RuntimeOrigin::root(), name.clone()));
		System::assert_has_event(RuntimeEvent::TxPause(pallet_tx_pause::Event::CallPaused {
			full_name: name.clone(),
		}));
		assert_ok!(TxPause::unpause(RuntimeOrigin::root(), name.clone()));
		System::assert_has_event(RuntimeEvent::TxPause(pallet_tx_pause::Event::CallUnpaused {
			full_name: name,
		}));
	});
}

// AC15
#[test]
fn ethereum_transact_is_filtered_at_dispatch() {
	new_test_ext().execute_with(|| {
		let key = eth_key();
		let source = eth_address(&key);
		let target = H160::repeat_byte(0x22);
		let source_account =
			<Runtime as pallet_evm::Config>::AddressMapping::into_account_id(source);
		let target_account =
			<Runtime as pallet_evm::Config>::AddressMapping::into_account_id(target);
		assert_ok!(Balances::force_set_balance(
			RuntimeOrigin::root(),
			MultiAddress::Id(source_account),
			1 << 100,
		));
		pallet_evm::AccountCodes::<Runtime>::insert(target, vec![0x00]);
		pallet_evm::AccountStorages::<Runtime>::insert(target, H256::zero(), H256::repeat_byte(1));
		let target_balance = Balances::free_balance(&target_account);

		assert_ok!(SafeMode::force_enter(RuntimeOrigin::root()));

		let xt =
			UncheckedExtrinsic::new_bare(RuntimeCall::Ethereum(pallet_ethereum::Call::transact {
				transaction: signed_legacy_tx(&key, target, 1_000),
			}));
		let outcome = Executive::apply_extrinsic(xt).expect("tx should be valid");
		assert_eq!(outcome, Err(frame_system::Error::<Runtime>::CallFiltered.into()));

		assert_eq!(Balances::free_balance(&target_account), target_balance);
		assert_eq!(
			pallet_evm::AccountStorages::<Runtime>::get(target, H256::zero()),
			H256::repeat_byte(1)
		);
	});
}

fn eth_block_with(transaction: pallet_ethereum::Transaction) -> ethereum::BlockV2 {
	let header = ethereum::PartialHeader {
		parent_hash: H256::zero(),
		beneficiary: H160::zero(),
		state_root: H256::zero(),
		receipts_root: H256::zero(),
		logs_bloom: Default::default(),
		difficulty: U256::zero(),
		number: U256::zero(),
		gas_limit: U256::from(u32::MAX),
		gas_used: U256::zero(),
		timestamp: 0,
		extra_data: vec![],
		mix_hash: H256::zero(),
		nonce: Default::default(),
	};
	ethereum::Block::new(header, vec![transaction], vec![])
}

// A block whose digest has a Frontier PreLog gets the Ethereum transactions in it run by
// pallet_ethereum's on_initialize, outside every call filter, so it must not import even when
// the transaction itself is valid.
#[test]
#[should_panic(expected = "blocks with a Frontier PreLog are not allowed")]
fn block_with_frontier_pre_log_is_refused() {
	new_test_ext().execute_with(|| {
		let key = eth_key();
		let source_account =
			<Runtime as pallet_evm::Config>::AddressMapping::into_account_id(eth_address(&key));
		assert_ok!(Balances::force_set_balance(
			RuntimeOrigin::root(),
			MultiAddress::Id(source_account),
			1 << 100,
		));
		assert_ok!(SafeMode::force_enter(RuntimeOrigin::root()));

		let pre_log = fp_consensus::PreLog::Block(eth_block_with(signed_legacy_tx(
			&key,
			H160::repeat_byte(0x22),
			1_000,
		)));
		let header = <runtime::Block as BlockT>::Header::new(
			2,
			Default::default(),
			Default::default(),
			System::block_hash(1),
			Digest {
				logs: vec![DigestItem::PreRuntime(
					fp_consensus::FRONTIER_ENGINE_ID,
					pre_log.encode(),
				)],
			},
		);
		<Runtime as sp_api::runtime_decl_for_core::CoreV5<runtime::Block>>::execute_block(
			runtime::Block::new(header, vec![]),
		);
	});
}

// AC16
#[test]
fn wrong_state_calls_change_nothing() {
	new_test_ext().execute_with(|| {
		assert_noop!(
			SafeMode::force_exit(RuntimeOrigin::root()),
			pallet_safe_mode::Error::<Runtime>::Exited
		);
		assert_noop!(
			SafeMode::force_extend(RuntimeOrigin::root()),
			pallet_safe_mode::Error::<Runtime>::Exited
		);

		assert_ok!(SafeMode::force_enter(RuntimeOrigin::root()));
		assert_noop!(
			SafeMode::force_enter(RuntimeOrigin::root()),
			pallet_safe_mode::Error::<Runtime>::Entered
		);

		let name = call_name("EVM", "call");
		assert_noop!(
			TxPause::unpause(RuntimeOrigin::root(), name.clone()),
			pallet_tx_pause::Error::<Runtime>::IsUnpaused
		);
		assert_ok!(TxPause::pause(RuntimeOrigin::root(), name.clone()));
		assert_noop!(
			TxPause::pause(RuntimeOrigin::root(), name),
			pallet_tx_pause::Error::<Runtime>::IsPaused
		);
	});
}

fn pause_list() -> Vec<AccountId> {
	SafeModePauseList::members().to_vec()
}

// AC18
#[test]
fn only_root_changes_the_pause_list() {
	new_test_ext().execute_with(|| {
		assert!(pause_list().is_empty());
		assert_noop!(
			SafeModePauseList::add_member(RuntimeOrigin::signed(alice()), MultiAddress::Id(bob())),
			DispatchError::BadOrigin
		);
		assert_ok!(SafeModePauseList::add_member(RuntimeOrigin::root(), MultiAddress::Id(bob())));
		assert_eq!(pause_list(), vec![bob()]);
		assert_noop!(
			SafeModePauseList::remove_member(RuntimeOrigin::signed(bob()), MultiAddress::Id(bob())),
			DispatchError::BadOrigin
		);
		for call in [
			pallet_membership::Call::swap_member {
				remove: MultiAddress::Id(bob()),
				add: MultiAddress::Id(charlie()),
			},
			pallet_membership::Call::reset_members { members: vec![charlie()] },
			pallet_membership::Call::set_prime { who: MultiAddress::Id(bob()) },
			pallet_membership::Call::clear_prime {},
		] {
			let err = RuntimeCall::SafeModePauseList(call)
				.dispatch(RuntimeOrigin::signed(bob()))
				.unwrap_err();
			assert_eq!(err.error, DispatchError::BadOrigin);
		}

		// change_key would let whoever holds a member's key move the place to a fresh key.
		let change_key = change_key();
		assert!(!filter(&change_key));
		let err = change_key.dispatch(RuntimeOrigin::signed(bob())).unwrap_err();
		assert_eq!(err.error, frame_system::Error::<Runtime>::CallFiltered.into());
		assert_eq!(pause_list(), vec![bob()]);
	});
}

// AC18
#[test]
fn wrapped_change_key_is_still_filtered() {
	new_test_ext().execute_with(|| {
		// bob is a member and signs the batch; the multisig account is a member whose
		// change_key is run by the multisig pallet.
		let multisig = pallet_multisig::Pallet::<Runtime>::multi_account_id(&[alice(), bob()], 1);
		assert_ok!(SafeModePauseList::reset_members(RuntimeOrigin::root(), vec![bob(), multisig]));
		let members = pause_list();
		let filtered: DispatchError = frame_system::Error::<Runtime>::CallFiltered.into();

		// batch reports an inner failure as an event and still returns Ok.
		assert_ok!(RuntimeCall::Utility(pallet_utility::Call::batch { calls: vec![change_key()] })
			.dispatch(RuntimeOrigin::signed(bob())));
		System::assert_last_event(
			pallet_utility::Event::BatchInterrupted { index: 0, error: filtered }.into(),
		);

		let err = RuntimeCall::Multisig(pallet_multisig::Call::as_multi_threshold_1 {
			other_signatories: vec![bob()],
			call: Box::new(change_key()),
		})
		.dispatch(RuntimeOrigin::signed(alice()))
		.unwrap_err();
		assert_eq!(err.error, filtered);

		assert_eq!(pause_list(), members);
	});
}

// AC18
#[test]
fn xcm_transact_cannot_carry_change_key() {
	// Transact checks the executor's SafeCallFilter before it dispatches.
	type TransactFilter = <runtime::xcm_config::XcmConfig as xcm_executor::Config>::SafeCallFilter;
	// The filter lets an ordinary call through, so the refusals below are about change_key.
	assert!(TransactFilter::contains(&RuntimeCall::Utility(pallet_utility::Call::batch {
		calls: vec![remark()]
	})));
	for call in [
		change_key(),
		RuntimeCall::Utility(pallet_utility::Call::batch { calls: vec![change_key()] }),
		RuntimeCall::Utility(pallet_utility::Call::batch_all { calls: vec![change_key()] }),
		RuntimeCall::Utility(pallet_utility::Call::as_derivative {
			index: 0,
			call: Box::new(change_key()),
		}),
		RuntimeCall::Multisig(pallet_multisig::Call::as_multi_threshold_1 {
			other_signatories: vec![bob()],
			call: Box::new(change_key()),
		}),
		RuntimeCall::Multisig(pallet_multisig::Call::as_multi {
			threshold: 2,
			other_signatories: vec![bob()],
			maybe_timepoint: None,
			call: Box::new(change_key()),
			max_weight: Weight::zero(),
		}),
	] {
		assert!(!TransactFilter::contains(&call));
	}
}

// AC19
#[test]
fn pause_list_member_can_only_enter() {
	new_test_ext().execute_with(|| {
		let member = || RuntimeOrigin::signed(bob());
		assert_noop!(SafeMode::force_enter(member()), DispatchError::BadOrigin);
		assert_ok!(SafeModePauseList::add_member(RuntimeOrigin::root(), MultiAddress::Id(bob())));

		assert_ok!(SafeMode::force_enter(member()));
		assert_eq!(
			pallet_safe_mode::EnteredUntil::<Runtime>::get(),
			Some(1 + PAUSE_LIST_ENTER_BLOCKS)
		);
		assert_noop!(SafeMode::force_enter(member()), pallet_safe_mode::Error::<Runtime>::Entered);
		assert_noop!(SafeMode::force_extend(member()), DispatchError::BadOrigin);
		assert_noop!(SafeMode::force_exit(member()), DispatchError::BadOrigin);
		assert_noop!(
			TxPause::pause(member(), call_name("Balances", "transfer_keep_alive")),
			DispatchError::BadOrigin
		);

		// Root still manages the list during the pause, then ends it.
		assert_ok!(SafeModePauseList::remove_member(
			RuntimeOrigin::root(),
			MultiAddress::Id(bob())
		));
		assert_ok!(SafeMode::force_exit(RuntimeOrigin::root()));
		assert_noop!(SafeMode::force_enter(member()), DispatchError::BadOrigin);
	});
}

// Written out, not read from the runtime, so widening the whitelist has to change this test too.
const EXCEPTED_PALLETS: [&str; 7] =
	["System", "Timestamp", "ParachainSystem", "Sudo", "Multisig", "SafeMode", "TxPause"];

/// The XCM calls whose arguments do not come out of `decodable_calls`.
fn xcm_calls() -> Vec<RuntimeCall> {
	use xcm::latest::{Asset, Assets, Location, WeightLimit};
	let here = || Box::new(xcm::VersionedLocation::from(Location::here()));
	let no_assets = || Box::new(xcm::VersionedAssets::from(Assets::new()));
	let asset = || Box::new(xcm::VersionedAsset::from(Asset::from((Location::here(), 1u128))));
	vec![
		RuntimeCall::PolkadotXcm(pallet_xcm::Call::limited_reserve_transfer_assets {
			dest: here(),
			beneficiary: here(),
			assets: no_assets(),
			fee_asset_item: 0,
			weight_limit: WeightLimit::Unlimited,
		}),
		RuntimeCall::PolkadotXcm(pallet_xcm::Call::limited_teleport_assets {
			dest: here(),
			beneficiary: here(),
			assets: no_assets(),
			fee_asset_item: 0,
			weight_limit: WeightLimit::Unlimited,
		}),
		RuntimeCall::PolkadotXcm(pallet_xcm::Call::transfer_assets_using_type_and_then {
			dest: here(),
			assets: no_assets(),
			assets_transfer_type: Box::new(xcm_executor::traits::TransferType::Teleport),
			remote_fees_id: Box::new(xcm::VersionedAssetId::from(xcm::latest::AssetId(
				Location::here(),
			))),
			fees_transfer_type: Box::new(xcm_executor::traits::TransferType::Teleport),
			custom_xcm_on_dest: Box::new(xcm::VersionedXcm::from(xcm::latest::Xcm::<()>::new())),
			weight_limit: WeightLimit::Unlimited,
		}),
		RuntimeCall::PolkadotXcm(pallet_xcm::Call::claim_assets {
			assets: no_assets(),
			beneficiary: here(),
		}),
		RuntimeCall::XTokens(orml_xtokens::Call::transfer_multiassets {
			assets: no_assets(),
			fee_item: 0,
			dest: here(),
			dest_weight_limit: WeightLimit::Unlimited,
		}),
		RuntimeCall::XTokens(orml_xtokens::Call::transfer_multiasset {
			asset: asset(),
			dest: here(),
			dest_weight_limit: WeightLimit::Unlimited,
		}),
		RuntimeCall::XTokens(orml_xtokens::Call::transfer_multiasset_with_fee {
			asset: asset(),
			fee: asset(),
			dest: here(),
			dest_weight_limit: WeightLimit::Unlimited,
		}),
		RuntimeCall::XTokens(orml_xtokens::Call::transfer_multicurrencies {
			currencies: vec![],
			fee_item: 0,
			dest: here(),
			dest_weight_limit: WeightLimit::Unlimited,
		}),
	]
}

/// Every call that decodes from `[pallet index, call index]` followed by one of four filler
/// patterns. Zero bytes fill most arguments. The versioned XCM types have no variant 0, so the
/// other patterns repeat the encoding of `Location::here()`, of an empty asset list, or of
/// `Location::here()` followed by a zero byte.
fn decodable_calls() -> Vec<RuntimeCall> {
	use parity_scale_codec::{Decode, Encode};
	let here = xcm::VersionedLocation::from(xcm::latest::Location::here()).encode();
	let no_assets = xcm::VersionedAssets::from(xcm::latest::Assets::new()).encode();
	let here_then_zero = [here.clone(), vec![0]].concat();
	let mut buffers: Vec<Vec<u8>> = [vec![0u8], here, no_assets, here_then_zero]
		.iter()
		.map(|filler| [vec![0, 0], filler.iter().copied().cycle().take(4096).collect()].concat())
		.collect();
	let mut calls = vec![];
	for pallet in 0..=u8::MAX {
		for call in 0..=u8::MAX {
			for bytes in &mut buffers {
				bytes[0] = pallet;
				bytes[1] = call;
				if let Ok(decoded) = RuntimeCall::decode(&mut &bytes[..]) {
					calls.push(decoded);
					break;
				}
			}
		}
	}
	calls
}

// Every call in the runtime is either in an excepted pallet or refused in safe mode. The second
// half checks that no call was left out of the walk. One value is checked per call, which is
// enough while `SafeModeWhitelistedCalls` decides by pallet name only; a whitelist that looks at
// call arguments would need values chosen per argument.
#[test]
fn every_runtime_call_is_excepted_or_refused_in_safe_mode() {
	use frame_support::traits::GetCallMetadata;
	new_test_ext().execute_with(|| {
		let mut calls = decodable_calls();
		calls.extend(xcm_calls());
		calls.extend(safe_mode_blocked_calls());
		assert_ok!(SafeMode::force_enter(RuntimeOrigin::root()));

		let mut walked = std::collections::BTreeSet::new();
		for call in &calls {
			let name = call.get_call_metadata();
			let excepted = EXCEPTED_PALLETS.contains(&name.pallet_name);
			assert_eq!(
				safe_mode_filter(call),
				excepted,
				"{}.{} in safe mode",
				name.pallet_name,
				name.function_name
			);
			if !excepted {
				assert!(
					!filter(call),
					"{}.{} passed BaseCallFilter",
					name.pallet_name,
					name.function_name
				);
			}
			walked.insert((name.pallet_name, name.function_name));
		}

		let missing: Vec<_> = RuntimeCall::get_module_names()
			.iter()
			.flat_map(|pallet| {
				RuntimeCall::get_call_names(pallet).iter().map(move |call| (*pallet, *call))
			})
			.filter(|name| !walked.contains(name))
			.collect();
		assert!(missing.is_empty(), "calls not walked: {missing:?}");
	});
}

// The same walk for tx pause: its whitelist holds exactly the calls of the excepted pallets.
// `whitelisted_pallets_cannot_be_paused` covers `TxPause::pause` itself.
#[test]
fn tx_pause_whitelist_is_exactly_the_excepted_pallets() {
	use frame_support::traits::GetCallMetadata;
	for pallet in RuntimeCall::get_module_names() {
		for call in RuntimeCall::get_call_names(pallet) {
			assert_eq!(
				<peaq_dev_runtime::TxPauseWhitelistedCalls as Contains<_>>::contains(&call_name(
					pallet, call
				)),
				EXCEPTED_PALLETS.contains(pallet),
				"{pallet}.{call}"
			);
		}
	}
}
