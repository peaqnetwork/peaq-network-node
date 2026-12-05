//! `getUnitsPerSecond` on the xcm-utils precompile (0x…0804) leaves no writes behind, also when
//! it runs inside a transaction: the ledger, `TotalIssuance`, foreign asset supply and the fee pot
//! are the same before and after.

mod common;

use common::*;
use frame_support::{
	storage::{with_transaction, TransactionOutcome},
	traits::{fungible, fungibles},
};
use pallet_evm_precompile_xcm_utils::XcmUtilsPrecompileCall;
use peaq_primitives_xcm::Balance;
use peaq_runtime::{
	xcm_config::XcmConfig, AccountId, Assets, Balances, PeaqPotAccount, Runtime, RuntimeOrigin,
	WeightToFee, XcAssetConfig,
};
use sp_core::{H160, U256};
use sp_runtime::DispatchError;
use sp_weights::{Weight, WeightToFee as _};
use xcm::{latest::prelude::*, VersionedLocation};

type PCall = XcmUtilsPrecompileCall<Runtime, XcmConfig>;

const PRECOMPILE: u64 = 2052;
const CALLER: H160 = H160::repeat_byte(0x11);
const STATIC_CALLER_CONTRACT: H160 = H160::repeat_byte(0x22);
const FOREIGN_ASSET_ID: u64 = 1;
const FOREIGN_UNITS_PER_SECOND: u128 = 7_000_000_000;

fn precompile_address() -> H160 {
	H160::from_low_u64_be(PRECOMPILE)
}

fn foreign_location() -> Location {
	Location::new(1, [Parachain(2000)])
}

fn caller_account() -> AccountId {
	evm_account(CALLER)
}

fn pot_foreign_balance() -> Balance {
	<Assets as fungibles::Inspect<AccountId>>::balance(FOREIGN_ASSET_ID, &PeaqPotAccount::get())
}

fn foreign_supply() -> Balance {
	<Assets as fungibles::Inspect<AccountId>>::total_issuance(FOREIGN_ASSET_ID)
}

/// Runtime code of a contract that forwards its calldata to the precompile with STATICCALL and
/// returns (or reverts with) whatever the precompile returned.
fn static_forwarder_code() -> Vec<u8> {
	let mut code = vec![
		0x36, 0x60, 0x00, 0x60, 0x00, 0x37, // calldatacopy(0, 0, calldatasize)
		0x60, 0x00, 0x60, 0x00, 0x36, 0x60, 0x00, // retSize, retOffset, argsSize, argsOffset
		0x73, // PUSH20 <precompile>
	];
	code.extend_from_slice(precompile_address().as_bytes());
	code.extend_from_slice(&[
		0x5a, 0xfa, // staticcall(gas, ...)
		0x3d, 0x60, 0x00, 0x60, 0x00, 0x3e, // returndatacopy(0, 0, returndatasize)
		0x60, 0x31, 0x57, // jumpi(49, success)
		0x3d, 0x60, 0x00, 0xfd, // revert(0, returndatasize)
		0x5b, 0x3d, 0x60, 0x00, 0xf3, // 49: jumpdest; return(0, returndatasize)
	]);
	code
}

fn ext() -> sp_io::TestExternalities {
	let mut ext = new_ext();
	ext.execute_with(|| {
		<Balances as fungible::Mutate<AccountId>>::mint_into(
			&caller_account(),
			1_000_000_000_000_000_000_000,
		)
		.unwrap();

		<Assets as fungibles::Create<AccountId>>::create(
			FOREIGN_ASSET_ID,
			caller_account(),
			true,
			1,
		)
		.unwrap();
		XcAssetConfig::register_asset_location(
			RuntimeOrigin::root(),
			Box::new(VersionedLocation::from(foreign_location())),
			FOREIGN_ASSET_ID,
		)
		.unwrap();
		XcAssetConfig::set_asset_units_per_second(
			RuntimeOrigin::root(),
			Box::new(VersionedLocation::from(foreign_location())),
			FOREIGN_UNITS_PER_SECOND,
		)
		.unwrap();

		pallet_evm::Pallet::<Runtime>::create_account(
			STATIC_CALLER_CONTRACT,
			static_forwarder_code(),
			None,
		)
		.unwrap();
	});
	ext
}

fn evm_call(target: H160, input: Vec<u8>) -> (bool, Vec<u8>) {
	common::evm_call(CALLER, target, input)
}

fn get_units_per_second(location: Location) -> Vec<u8> {
	PCall::get_units_per_second { location }.into()
}

fn units(returned: &[u8]) -> U256 {
	assert_eq!(returned.len(), 32, "a uint256 is returned: {returned:?}");
	U256::from_big_endian(returned)
}

struct Snapshot {
	issuance: Balance,
	ledger: Balance,
	pots: Balance,
	caller: Balance,
	foreign_supply: Balance,
	pot_foreign: Balance,
}

fn snapshot() -> Snapshot {
	Snapshot {
		issuance: native_issuance(),
		ledger: ledger_total(),
		pots: block_reward_pots(),
		caller: native_balance(&caller_account()),
		foreign_supply: foreign_supply(),
		pot_foreign: pot_foreign_balance(),
	}
}

/// Nothing but the gas fee moved: issuance, ledger and the foreign asset are unchanged, and the
/// sinks gained exactly what the caller paid.
fn assert_only_gas_moved(before: &Snapshot) {
	let after = snapshot();
	assert_eq!(after.issuance, before.issuance, "TotalIssuance changed");
	assert_eq!(after.ledger, before.ledger, "the ledger total changed");
	assert_eq!(
		after.pots - before.pots,
		before.caller - after.caller,
		"the sinks gained more than the caller paid in gas"
	);
	assert_eq!(after.foreign_supply, before.foreign_supply, "the foreign asset supply changed");
	assert_eq!(after.pot_foreign, before.pot_foreign, "the fee pot's foreign balance changed");
}

fn native_units_per_second() -> U256 {
	WeightToFee::weight_to_fee(&Weight::from_parts(1_000_000_000_000, 0)).into()
}

// AC1
#[test]
fn native_location_called_twice_from_a_transaction_leaves_no_writes() {
	ext().execute_with(|| {
		for _ in 0..2 {
			let before = snapshot();
			frame_system::Pallet::<Runtime>::reset_events();

			let (ok, returned) =
				evm_call(precompile_address(), get_units_per_second(Location::here()));

			assert!(ok, "the call succeeds: {returned:?}");
			assert_eq!(units(&returned), native_units_per_second());
			assert_eq!(issued_events(), 0, "no `Balances::Issued` event");
			assert_only_gas_moved(&before);
		}
	});
}

// AC1b
#[test]
fn native_location_through_staticcall_returns_the_same_value() {
	ext().execute_with(|| {
		let (ok, returned) =
			evm_call(STATIC_CALLER_CONTRACT, get_units_per_second(Location::here()));

		assert!(ok, "the static call succeeds: {returned:?}");
		assert_eq!(units(&returned), native_units_per_second());
	});
}

// AC2
#[test]
fn foreign_location_from_a_transaction_leaves_no_writes() {
	ext().execute_with(|| {
		let before = snapshot();

		let (ok, returned) =
			evm_call(precompile_address(), get_units_per_second(foreign_location()));

		assert!(ok, "the call succeeds: {returned:?}");
		assert_eq!(units(&returned), U256::from(FOREIGN_UNITS_PER_SECOND));
		assert_only_gas_moved(&before);
	});
}

// AC2b
#[test]
fn unregistered_location_reverts_and_leaves_no_writes() {
	ext().execute_with(|| {
		let before = snapshot();

		let (ok, returned) = evm_call(
			precompile_address(),
			get_units_per_second(Location::new(1, [Parachain(9999)])),
		);

		assert!(!ok, "the call reverts");
		let reason = String::from_utf8_lossy(&returned);
		assert!(reason.contains("Asset not supported as fee payment"), "{reason}");
		assert_only_gas_moved(&before);
	});
}

/// Runs `f` inside `depth` nested storage transactions, committing each.
fn nested<R>(depth: u32, f: impl FnOnce() -> R) -> R {
	if depth == 0 {
		return f();
	}
	with_transaction(|| TransactionOutcome::Commit(Ok::<_, DispatchError>(nested(depth - 1, f))))
		.unwrap()
}

// AC2c (synthetic: no real call path reaches the precompile 255 transactions deep). With no
// transaction layer left the precompile must revert rather than price without a rollback.
#[test]
fn at_the_storage_transaction_limit_the_call_reverts_and_leaves_no_writes() {
	ext().execute_with(|| {
		let before = snapshot();

		let (ok, _) = nested(frame_support::storage::transactional::TRANSACTIONAL_LIMIT, || {
			evm_call(precompile_address(), get_units_per_second(Location::here()))
		});

		assert!(!ok, "the call reverts");
		assert_only_gas_moved(&before);
	});
}
