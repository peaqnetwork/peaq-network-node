//! Who may send an arbitrary XCM with `pallet_xcm::send`: only Root. A signed account, directly or
//! through the xcm-utils precompile's `xcmSend`, may not. Cross-chain transfers do not go through
//! `SendXcmOrigin` and keep working.

mod common;

use common::*;
use cumulus_pallet_parachain_system::PendingUpwardMessages;
use frame_support::traits::fungibles;
use pallet_evm_precompile_xcm_utils::XcmUtilsPrecompileCall;
use parity_scale_codec::Encode;
use peaq_primitives_xcm::Balance;
use peaq_runtime::{
	xcm_config::XcmConfig, AccountId, Assets, PolkadotXcm, Runtime, RuntimeCall, RuntimeOrigin,
	XTokens, XcAssetConfig,
};
use sp_core::H160;
use sp_runtime::{traits::Dispatchable, DispatchError};
use xcm::{latest::prelude::*, VersionedAssetId, VersionedAssets, VersionedLocation, VersionedXcm};
use xcm_executor::traits::TransferType;

const ALICE: [u8; 32] = [1; 32];
const EOA: H160 = H160::repeat_byte(0x11);
const RELAY_ASSET_ID: u64 = 1;
const RELAY_AMOUNT: Balance = 1_000_000_000_000;

fn pending_upward() -> usize {
	PendingUpwardMessages::<Runtime>::get().len()
}

fn clear_origin() -> Box<VersionedXcm<()>> {
	Box::new(VersionedXcm::from(Xcm(vec![ClearOrigin])))
}

fn parent() -> Box<VersionedLocation> {
	Box::new(VersionedLocation::from(Location::parent()))
}

fn ext() -> sp_io::TestExternalities {
	let mut ext = new_ext();
	ext.execute_with(|| {
		// Without a known XCM version for the relay chain the router refuses every message.
		PolkadotXcm::force_default_xcm_version(RuntimeOrigin::root(), Some(xcm::latest::VERSION))
			.unwrap();
		fund(&account(ALICE), 1_000_000_000_000);
		fund(&evm_account(EOA), 1_000_000_000_000_000_000_000);
	});
	ext
}

// AC1
#[test]
fn signed_account_cannot_raw_send() {
	ext().execute_with(|| {
		let before = pending_upward();

		let result =
			PolkadotXcm::send(RuntimeOrigin::signed(account(ALICE)), parent(), clear_origin());

		assert_eq!(result, Err(DispatchError::BadOrigin));
		assert_eq!(pending_upward(), before);
	});
}

// AC2
#[test]
fn eoa_cannot_raw_send_through_the_precompile() {
	ext().execute_with(|| {
		let before = pending_upward();
		let input: Vec<u8> = XcmUtilsPrecompileCall::<Runtime, XcmConfig>::xcm_send {
			dest: Location::parent(),
			message: clear_origin().encode().into(),
		}
		.into();

		let (ok, returned) = evm_call(EOA, xcm_utils_precompile(), input);

		assert!(!ok, "xcmSend reverts");
		let reason = String::from_utf8_lossy(&returned);
		assert!(reason.contains("BadOrigin"), "the revert names the origin check: {reason}");
		assert_eq!(pending_upward(), before);
	});
}

// AC3
#[test]
fn root_can_raw_send() {
	ext().execute_with(|| {
		let before = pending_upward();

		assert_eq!(PolkadotXcm::send(RuntimeOrigin::root(), parent(), clear_origin()), Ok(()));

		assert_eq!(pending_upward(), before + 1);
	});
}

// AC4: a transfer of the relay token back to the relay chain still reaches the upward queue.
#[test]
fn relay_token_transfer_to_the_relay_chain_still_works() {
	ext().execute_with(|| {
		let alice = account(ALICE);
		<Assets as fungibles::Create<AccountId>>::create(RELAY_ASSET_ID, alice.clone(), true, 1)
			.unwrap();
		<Assets as fungibles::Mutate<AccountId>>::mint_into(
			RELAY_ASSET_ID,
			&alice,
			10 * RELAY_AMOUNT,
		)
		.unwrap();
		XcAssetConfig::register_asset_location(RuntimeOrigin::root(), parent(), RELAY_ASSET_ID)
			.unwrap();
		let before = pending_upward();

		XTokens::transfer(
			RuntimeOrigin::signed(alice.clone()),
			RELAY_ASSET_ID,
			RELAY_AMOUNT,
			Box::new(VersionedLocation::from(Location::new(
				1,
				[AccountId32 { network: None, id: [9; 32] }],
			))),
			Unlimited,
		)
		.unwrap();

		assert_eq!(pending_upward(), before + 1);
		// Alice also pays the delivery fee on top of the amount; xcm_delivery_fee.rs checks its
		// size.
		assert!(
			<Assets as fungibles::Inspect<AccountId>>::balance(RELAY_ASSET_ID, &alice) <
				9 * RELAY_AMOUNT
		);
	});
}

// AC7: a signed origin cannot dispatch `transfer_assets_using_type_and_then`.
#[test]
fn signed_transfer_assets_using_type_and_then_is_filtered() {
	ext().execute_with(|| {
		let before = pending_upward();
		let call =
			RuntimeCall::PolkadotXcm(pallet_xcm::Call::transfer_assets_using_type_and_then {
				dest: parent(),
				assets: Box::new(VersionedAssets::from(xcm::latest::Assets::from(vec![(
					Here, 1u128,
				)
					.into()]))),
				assets_transfer_type: Box::new(TransferType::LocalReserve),
				remote_fees_id: Box::new(VersionedAssetId::from(AssetId(Here.into()))),
				fees_transfer_type: Box::new(TransferType::LocalReserve),
				custom_xcm_on_dest: clear_origin(),
				weight_limit: Unlimited,
			});

		let result = call.dispatch(RuntimeOrigin::signed(account(ALICE)));

		assert_eq!(
			result.map_err(|e| e.error),
			Err(frame_system::Error::<Runtime>::CallFiltered.into())
		);
		assert_eq!(pending_upward(), before);
	});
}
