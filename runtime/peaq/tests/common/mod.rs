//! Shared setup for the peaq runtime tests: an externality with the block-reward sinks in place,
//! and the two numbers the ledger tests compare.

#![allow(dead_code)]

use fp_evm::CallInfo;
use frame_support::{traits::fungible, weights::Weight};
use pallet_evm::{AddressMapping, FeeCalculator, GasWeightMapping, Runner};
use peaq_primitives_xcm::Balance;
use peaq_runtime::{AccountId, Balances, BlockRewardMigrationSinks, Runtime};
use sp_core::{H160, U256};

pub fn account(id: [u8; 32]) -> AccountId {
	id.into()
}

pub fn native_balance(who: &AccountId) -> Balance {
	<Balances as fungible::Inspect<AccountId>>::balance(who)
}

/// Mints `amount` PEAQ into `who`.
pub fn fund(who: &AccountId, amount: Balance) {
	<Balances as fungible::Mutate<AccountId>>::mint_into(who, amount).unwrap();
}

/// The xcm-utils precompile (0x…0804).
pub fn xcm_utils_precompile() -> H160 {
	H160::from_low_u64_be(2052)
}

pub fn native_issuance() -> Balance {
	<Balances as fungible::Inspect<AccountId>>::total_issuance()
}

/// The sum of free and reserved balance over every account in `System::Account`. On a consistent
/// chain this equals `TotalIssuance`.
pub fn ledger_total() -> Balance {
	frame_system::Account::<Runtime>::iter()
		.map(|(_, info)| info.data.free + info.data.reserved)
		.sum()
}

/// What the block-reward sinks hold together; native fees end up there.
pub fn block_reward_pots() -> Balance {
	BlockRewardMigrationSinks::get()
		.iter()
		.map(|sink| native_balance(&pallet_block_reward::Pallet::<Runtime>::resolve(&sink.target)))
		.sum()
}

/// The `Balances::Issued` events deposited since the last `reset_events`.
pub fn issued_events() -> usize {
	frame_system::Pallet::<Runtime>::events()
		.into_iter()
		.filter(|record| {
			matches!(
				record.event,
				peaq_runtime::RuntimeEvent::Balances(pallet_balances::Event::Issued { .. })
			)
		})
		.count()
}

/// An empty chain at block 1 with the runtime's block-reward sinks configured.
pub fn new_ext() -> sp_io::TestExternalities {
	let mut ext = sp_io::TestExternalities::default();
	ext.execute_with(|| {
		frame_system::Pallet::<Runtime>::set_block_number(1);
		pallet_block_reward::Sinks::<Runtime>::put(
			frame_support::BoundedVec::try_from(BlockRewardMigrationSinks::get()).unwrap(),
		);
	});
	ext
}

/// Gas limit of every EVM call made by these helpers.
pub const GAS: u64 = 1_000_000;

pub fn evm_account(address: H160) -> AccountId {
	<Runtime as pallet_evm::Config>::AddressMapping::into_account_id(address)
}

/// A transactional EVM call from `source` with a priority fee of zero, as an Ethereum transaction
/// would run it. Returns whether it succeeded and the returned (or revert) bytes.
pub fn evm_call(source: H160, target: H160, input: Vec<u8>) -> (bool, Vec<u8>) {
	let info = evm_call_info(source, target, input, None);
	(info.exit_reason.is_succeed(), info.value)
}

/// Like `evm_call`, but returns the whole result (logs and used gas included).
pub fn evm_call_result(source: H160, target: H160, input: Vec<u8>) -> CallInfo {
	evm_call_info(source, target, input, None)
}

/// Like `evm_call`, but with a weight limit and a proof size base cost of zero, so the result's
/// `weight_info.proof_size_usage` is the proof size the call recorded.
pub fn evm_call_recording_proof_size(source: H160, target: H160, input: Vec<u8>) -> CallInfo {
	let weight_limit = <Runtime as pallet_evm::Config>::GasWeightMapping::gas_to_weight(GAS, true);
	evm_call_info(source, target, input, Some(weight_limit))
}

fn evm_call_info(
	source: H160,
	target: H160,
	input: Vec<u8>,
	weight_limit: Option<Weight>,
) -> CallInfo {
	let base_fee = <Runtime as pallet_evm::Config>::FeeCalculator::min_gas_price().0;
	<Runtime as pallet_evm::Config>::Runner::call(
		source,
		target,
		input,
		U256::zero(),
		GAS,
		Some(base_fee),
		Some(U256::zero()),
		None,
		Vec::new(),
		true,
		true,
		weight_limit,
		// With a weight limit, start the recorded proof size at zero.
		weight_limit.map(|_| 0),
		<Runtime as pallet_evm::Config>::config(),
	)
	.expect("the call is accepted")
}
