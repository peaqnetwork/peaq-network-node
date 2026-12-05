//! Each asset is reachable through the ERC20 precompile at exactly one address, the one
//! `asset_id_to_address` gives, and the asset precompiles account for the reads they make when
//! they map an EVM address to an account.

mod common;

use common::*;
use frame_support::traits::fungibles;
use pallet_evm_precompile_xtokens::XtokensPrecompileCall;
use peaq_primitives_xcm::EVMAddressToAssetId;
use peaq_runtime::{AccountId, Assets, Runtime};
use precompile_utils::solidity::codec::Address;
use sp_core::{H160, U256};
use xcm::latest::prelude::*;

const ASSET_ID: u64 = 1;
const HOLDER: H160 = H160::repeat_byte(0x11);
const AMOUNT: u128 = 1_000;

/// `proof_size_usage` of `balanceOf(new address)` and `allowance(new address, new address)` on
/// base 9c3e606e, measured with `evm_call_recording_proof_size`.
const BASE_BALANCE_OF: u64 = 466;
const BASE_ALLOWANCE: u64 = 466;
/// `AddressUnification::Accounts`: Twox64Concat key (8) + H160 (20) + AccountId (32).
const MAPPING_READ: u64 = 60;

fn ext() -> sp_io::TestExternalities {
	let mut ext = new_ext();
	ext.execute_with(|| {
		let holder = evm_account(HOLDER);
		fund(&holder, 1_000_000_000_000_000_000_000);
		<Assets as fungibles::Create<AccountId>>::create(ASSET_ID, holder.clone(), true, 1)
			.unwrap();
		<Assets as fungibles::Mutate<AccountId>>::mint_into(ASSET_ID, &holder, AMOUNT).unwrap();
	});
	ext
}

fn canonical_address() -> H160 {
	<Runtime as EVMAddressToAssetId<u64>>::asset_id_to_address(ASSET_ID).unwrap()
}

/// The canonical address with byte 4 changed: same low 64 bits, different address.
fn other_address() -> H160 {
	let mut bytes = canonical_address().0;
	bytes[4] = 0x01;
	H160(bytes)
}

fn word(address: H160) -> [u8; 32] {
	let mut word = [0u8; 32];
	word[12..].copy_from_slice(address.as_bytes());
	word
}

fn balance_of(who: H160) -> Vec<u8> {
	let mut input = vec![0x70, 0xa0, 0x82, 0x31];
	input.extend_from_slice(&word(who));
	input
}

fn allowance(owner: H160, spender: H160) -> Vec<u8> {
	let mut input = vec![0xdd, 0x62, 0xed, 0x3e];
	input.extend_from_slice(&word(owner));
	input.extend_from_slice(&word(spender));
	input
}

// AC4
#[test]
fn asset_answers_only_at_its_canonical_address() {
	ext().execute_with(|| {
		let (ok, returned) = evm_call(HOLDER, canonical_address(), balance_of(HOLDER));
		assert!(ok);
		assert_eq!(U256::from_big_endian(&returned), U256::from(AMOUNT));

		let (ok, returned) = evm_call(HOLDER, other_address(), balance_of(HOLDER));
		assert!(ok, "a call to an address without code succeeds");
		assert!(returned.is_empty(), "no precompile answers: {returned:?}");
	});
}

// AC5a
#[test]
fn address_mapping_reads_are_recorded_as_proof_size() {
	ext().execute_with(|| {
		let info = evm_call_recording_proof_size(
			HOLDER,
			canonical_address(),
			balance_of(H160::repeat_byte(0x21)),
		);
		assert!(info.exit_reason.is_succeed());
		let used = info.weight_info.unwrap().proof_size_usage.unwrap();
		assert!(used >= BASE_BALANCE_OF + MAPPING_READ, "balanceOf recorded {used}");

		let info = evm_call_recording_proof_size(
			HOLDER,
			canonical_address(),
			allowance(H160::repeat_byte(0x22), H160::repeat_byte(0x23)),
		);
		assert!(info.exit_reason.is_succeed());
		let used = info.weight_info.unwrap().proof_size_usage.unwrap();
		assert!(used >= BASE_ALLOWANCE + 2 * MAPPING_READ, "allowance recorded {used}");
	});
}

// AC7
#[test]
fn xtokens_refuses_a_non_canonical_asset_address() {
	ext().execute_with(|| {
		let input: Vec<u8> = XtokensPrecompileCall::<Runtime>::transfer {
			currency_address: Address(other_address()),
			amount: U256::one(),
			destination: Location::new(1, [AccountId32 { network: None, id: [9; 32] }]),
			weight: 1_000_000_000,
		}
		.into();

		let (ok, returned) = evm_call(HOLDER, H160::from_low_u64_be(2051), input);

		assert!(!ok);
		let reason = String::from_utf8_lossy(&returned);
		assert!(reason.contains("Cannot convert into currency id"), "reverted with: {reason}");
	});
}
