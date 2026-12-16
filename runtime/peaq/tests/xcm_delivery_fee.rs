//! Messages to the relay chain carry a delivery fee in the relay chain token. The price grows while
//! the upward queue is backed up, and Root does not pay it.

mod common;

use common::*;
use cumulus_pallet_parachain_system::{
	HostConfiguration, PendingUpwardMessages, UpwardDeliveryFeeFactor,
};
use cumulus_primitives_core::AbridgedHostConfiguration;
use frame_support::traits::fungibles;
use parity_scale_codec::{Decode, Encode};
use peaq_primitives_xcm::Balance;
use peaq_runtime::{
	xcm_config::{
		LocationToAccountId, ToParentBaseDeliveryFee, ToParentByteFee, TreasuryAccount, XcmConfig,
		XcmRouter,
	},
	AccountId, Assets as RelayAssets, PolkadotXcm, Runtime, RuntimeCall, RuntimeOrigin,
	XcAssetConfig,
};
use polkadot_primitives::AsyncBackingParams;
use runtime_common::DOLLARS;
use sp_runtime::{traits::Dispatchable, FixedPointNumber, FixedU128};
use xcm::{
	latest::{prelude::*, AssetTransferFilter},
	VersionedAssets, VersionedLocation, VersionedXcm,
};
use xcm_executor::{traits::ConvertLocation, XcmExecutor};

const ALICE: [u8; 32] = [1; 32];
const RELAY_ASSET_ID: u64 = 1;
const RELAY_AMOUNT: Balance = 1_000_000_000_000;
const SIBLING: u32 = 2000;
/// Size of the call carried by the large messages below.
const LARGE_CALL: usize = 60_000;

fn pending_upward() -> usize {
	PendingUpwardMessages::<Runtime>::get().len()
}

fn parent() -> Box<VersionedLocation> {
	Box::new(VersionedLocation::from(Location::parent()))
}

fn relay_account() -> Box<VersionedLocation> {
	Box::new(VersionedLocation::from(Location::new(
		1,
		[AccountId32 { network: None, id: [9; 32] }],
	)))
}

fn relay_balance(who: &AccountId) -> Balance {
	<RelayAssets as fungibles::Inspect<AccountId>>::balance(RELAY_ASSET_ID, who)
}

fn treasury_relay_balance() -> Balance {
	relay_balance(&TreasuryAccount::get())
}

/// A message whose only content is a `Transact` with a `LARGE_CALL`-byte call.
fn large_message() -> Xcm<()> {
	Xcm(vec![Transact {
		origin_kind: OriginKind::SovereignAccount,
		fallback_max_weight: None,
		call: vec![0u8; LARGE_CALL].into(),
	}])
}

/// The fee the router should ask for `msg` while the fee factor is `factor`.
fn expected_fee(msg: &Xcm<()>, factor: u128) -> Balance {
	factor * (ToParentBaseDeliveryFee::get() + msg.encoded_size() as u128 * ToParentByteFee::get())
}

/// What the router asks for to deliver `msg` to the relay chain.
fn quote(msg: Xcm<()>) -> Assets {
	let (_, price) =
		<XcmRouter as SendXcm>::validate(&mut Some(Location::parent()), &mut Some(msg)).unwrap();
	price
}

/// The last message in the upward queue, decoded.
fn last_upward_message() -> Xcm<()> {
	let raw = PendingUpwardMessages::<Runtime>::get().pop().expect("a message is queued");
	VersionedXcm::<()>::decode(&mut &raw[..]).unwrap().try_into().unwrap()
}

/// Relay token registered as a foreign asset; Alice holds some, and the treasury holds the
/// minimum balance so a fee of any size can be deposited.
fn ext() -> sp_io::TestExternalities {
	let mut ext = new_ext();
	ext.execute_with(|| {
		// Without a known XCM version for the relay chain the router refuses every message.
		PolkadotXcm::force_default_xcm_version(RuntimeOrigin::root(), Some(xcm::latest::VERSION))
			.unwrap();
		let alice = account(ALICE);
		fund(&alice, 1_000 * DOLLARS);
		<RelayAssets as fungibles::Create<AccountId>>::create(
			RELAY_ASSET_ID,
			alice.clone(),
			true,
			1,
		)
		.unwrap();
		<RelayAssets as fungibles::Mutate<AccountId>>::mint_into(
			RELAY_ASSET_ID,
			&alice,
			10 * RELAY_AMOUNT,
		)
		.unwrap();
		<RelayAssets as fungibles::Mutate<AccountId>>::mint_into(
			RELAY_ASSET_ID,
			&TreasuryAccount::get(),
			1,
		)
		.unwrap();
		XcAssetConfig::register_asset_location(RuntimeOrigin::root(), parent(), RELAY_ASSET_ID)
			.unwrap();
	});
	ext
}

// AC3
#[test]
fn root_sends_without_a_delivery_fee() {
	ext().execute_with(|| {
		let (queued, treasury) = (pending_upward(), treasury_relay_balance());

		let result = PolkadotXcm::send(
			RuntimeOrigin::root(),
			parent(),
			Box::new(VersionedXcm::from(Xcm(vec![ClearOrigin]))),
		);

		assert_eq!(result, Ok(()));
		assert_eq!(pending_upward(), queued + 1);
		assert_eq!(treasury_relay_balance(), treasury);
	});
}

// AC4
#[test]
fn router_quotes_the_base_fee_plus_a_fee_per_byte_in_the_relay_token() {
	ext().execute_with(|| {
		let msg = Xcm(vec![ClearOrigin]);
		let fee = expected_fee(&msg, 1);

		// 0.03 DOT plus 2 bytes at 0.000005 DOT, in plancks (1 DOT = 10^10).
		assert_eq!(fee, 300_100_000);
		assert_eq!(quote(msg), (Location::parent(), fee).into());
	});
}

// AC5
#[test]
fn quote_follows_the_fee_factor() {
	ext().execute_with(|| {
		let msg = Xcm(vec![ClearOrigin]);
		UpwardDeliveryFeeFactor::<Runtime>::put(FixedU128::from(2));

		assert_eq!(quote(msg.clone()), (Location::parent(), expected_fee(&msg, 2)).into());
	});
}

// AC5b
#[test]
fn quote_rises_while_the_upward_queue_is_backed_up() {
	ext().execute_with(|| {
		HostConfiguration::<Runtime>::put(AbridgedHostConfiguration {
			max_code_size: 3 * 1024 * 1024,
			max_head_data_size: 20 * 1024,
			max_upward_queue_count: 1_000,
			max_upward_queue_size: 100_000,
			max_upward_message_size: 65_531,
			max_upward_message_num_per_candidate: 16,
			hrmp_max_message_num_per_candidate: 10,
			validation_upgrade_cooldown: 10,
			validation_upgrade_delay: 10,
			async_backing_params: AsyncBackingParams {
				max_candidate_depth: 3,
				allowed_ancestry_len: 2,
			},
		});
		// One large message fills the queue past half its size.
		PolkadotXcm::send(
			RuntimeOrigin::root(),
			parent(),
			Box::new(VersionedXcm::from(large_message())),
		)
		.unwrap();

		let factor = UpwardDeliveryFeeFactor::<Runtime>::get();
		assert!(factor > FixedU128::from(1));
		let msg = Xcm(vec![ClearOrigin]);
		let unloaded = expected_fee(&msg, 1);
		assert_eq!(quote(msg), (Location::parent(), factor.saturating_mul_int(unloaded)).into());
	});
}

/// Alice sends `amount` of the relay token to an account on the relay chain with `XTokens`.
fn xtokens_transfer(amount: Balance) -> RuntimeCall {
	RuntimeCall::XTokens(orml_xtokens::Call::transfer {
		currency_id: RELAY_ASSET_ID,
		amount,
		dest: relay_account(),
		dest_weight_limit: Unlimited,
	})
}

// AC6a
#[test]
fn relay_token_transfer_pays_the_delivery_fee_to_the_treasury() {
	ext().execute_with(|| {
		let alice = account(ALICE);
		let (queued, treasury, held) =
			(pending_upward(), treasury_relay_balance(), relay_balance(&alice));

		xtokens_transfer(RELAY_AMOUNT)
			.dispatch(RuntimeOrigin::signed(alice.clone()))
			.unwrap();

		assert_eq!(pending_upward(), queued + 1);
		let fee = expected_fee(&last_upward_message(), 1);
		assert_eq!(treasury_relay_balance() - treasury, fee);
		// XTokens takes the fee from the sender's account, on top of the amount sent.
		assert_eq!(held - relay_balance(&alice), RELAY_AMOUNT + fee);
	});
}

// AC6b
#[test]
fn relay_token_transfer_without_enough_left_for_the_delivery_fee_fails() {
	ext().execute_with(|| {
		// Carol holds exactly what she sends, nothing left for the fee.
		let carol = account([3; 32]);
		<RelayAssets as fungibles::Mutate<AccountId>>::mint_into(
			RELAY_ASSET_ID,
			&carol,
			RELAY_AMOUNT,
		)
		.unwrap();
		let (queued, treasury) = (pending_upward(), treasury_relay_balance());

		let result = xtokens_transfer(RELAY_AMOUNT).dispatch(RuntimeOrigin::signed(carol.clone()));

		assert_eq!(
			result.map_err(|e| e.error),
			Err(orml_xtokens::Error::<Runtime>::XcmExecutionFailed.into())
		);
		assert_eq!(relay_balance(&carol), RELAY_AMOUNT);
		assert_eq!(treasury_relay_balance(), treasury);
		assert_eq!(pending_upward(), queued);

		// With more than the fee left over, the same transfer goes through.
		<RelayAssets as fungibles::Mutate<AccountId>>::mint_into(
			RELAY_ASSET_ID,
			&carol,
			RELAY_AMOUNT,
		)
		.unwrap();
		xtokens_transfer(RELAY_AMOUNT).dispatch(RuntimeOrigin::signed(carol)).unwrap();
		assert_eq!(pending_upward(), queued + 1);
	});
}

/// Alice sends `assets` to an account on the relay chain with `PolkadotXcm::transfer_assets`.
fn transfer_assets(assets: Asset) -> RuntimeCall {
	RuntimeCall::PolkadotXcm(pallet_xcm::Call::transfer_assets {
		dest: parent(),
		beneficiary: Box::new(VersionedLocation::from(Location::new(
			0,
			[AccountId32 { network: None, id: [9; 32] }],
		))),
		assets: Box::new(VersionedAssets::from(Assets::from(vec![assets]))),
		fee_asset_item: 0,
		weight_limit: Unlimited,
	})
}

// AC7
#[test]
fn transfer_assets_of_the_relay_token_pays_the_delivery_fee_to_the_treasury() {
	ext().execute_with(|| {
		let (queued, treasury) = (pending_upward(), treasury_relay_balance());

		transfer_assets((Location::parent(), RELAY_AMOUNT).into())
			.dispatch(RuntimeOrigin::signed(account(ALICE)))
			.unwrap();

		assert_eq!(pending_upward(), queued + 1);
		let fee = expected_fee(&last_upward_message(), 1);
		assert_eq!(treasury_relay_balance() - treasury, fee);
	});
}

// AC12
#[test]
fn native_token_transfer_to_the_relay_chain_without_the_relay_token_fails() {
	ext().execute_with(|| {
		let bob = account([2; 32]);
		fund(&bob, 1_000 * DOLLARS);
		let (queued, held) = (pending_upward(), native_balance(&bob));

		let result =
			transfer_assets((Here, DOLLARS).into()).dispatch(RuntimeOrigin::signed(bob.clone()));

		assert_eq!(
			result.map_err(|e| e.error),
			Err(pallet_xcm::Error::<Runtime>::FeesNotMet.into())
		);
		assert_eq!(native_balance(&bob), held);
		assert_eq!(pending_upward(), queued);
	});
}

/// Runs an inbound message from sibling `SIBLING` that withdraws 10 PEAQ from its sovereign
/// account, buys execution, then ends with `last`.
fn execute_from_sibling(last: Instruction<RuntimeCall>) -> Outcome {
	let sibling = Location::new(1, [Parachain(SIBLING)]);
	let sovereign = LocationToAccountId::convert_location(&sibling).unwrap();
	fund(&sovereign, 100 * DOLLARS);
	let peaq = |amount: Balance| -> Asset { (Here, amount).into() };
	let message = Xcm(vec![
		WithdrawAsset(peaq(10 * DOLLARS).into()),
		BuyExecution { fees: peaq(10 * DOLLARS), weight_limit: Unlimited },
		last,
	]);
	let mut id = [0u8; 32];
	XcmExecutor::<XcmConfig>::prepare_and_execute(
		sibling,
		message,
		&mut id,
		Weight::from_parts(u64::MAX / 2, u64::MAX / 2),
		Weight::zero(),
	)
}

/// The inbound message must stop with `expected` and leave the queue alone.
fn assert_stops_with(expected: XcmError, last: Instruction<RuntimeCall>) {
	ext().execute_with(|| {
		let queued = pending_upward();

		let outcome = execute_from_sibling(last);

		match outcome {
			Outcome::Incomplete { error, .. } if error == expected => {},
			other => panic!("expected Incomplete with {expected:?}, got {other:?}"),
		}
		assert_eq!(pending_upward(), queued);
	});
}

// AC11 (i)
#[test]
fn sibling_deposit_reserve_asset_to_the_relay_chain_needs_the_relay_token_fee() {
	assert_stops_with(
		XcmError::NotHoldingFees,
		DepositReserveAsset {
			assets: Wild(AllCounted(1)),
			dest: Location::parent(),
			xcm: Xcm(vec![ClearOrigin]),
		},
	);
}

// AC11 (ii): stopped by the reserve check before any fee is looked at: the relay chain is not
// the reserve of PEAQ.
#[test]
fn sibling_initiate_reserve_withdraw_of_peaq_to_the_relay_chain_is_refused() {
	assert_stops_with(
		XcmError::UntrustedReserveLocation,
		InitiateReserveWithdraw {
			assets: Wild(AllCounted(1)),
			reserve: Location::parent(),
			xcm: Xcm(vec![ClearOrigin]),
		},
	);
}

// AC11 (iii)
#[test]
fn sibling_transfer_reserve_asset_to_the_relay_chain_needs_the_relay_token_fee() {
	assert_stops_with(
		XcmError::NotHoldingFees,
		TransferReserveAsset {
			assets: (Here, DOLLARS).into(),
			dest: Location::parent(),
			xcm: Xcm(vec![ClearOrigin]),
		},
	);
}

// AC11 (iv): stopped by the same reserve check as (ii).
#[test]
fn sibling_initiate_transfer_of_peaq_to_the_relay_chain_is_refused() {
	assert_stops_with(
		XcmError::UntrustedReserveLocation,
		InitiateTransfer {
			destination: Location::parent(),
			remote_fees: None,
			preserve_origin: false,
			assets: vec![AssetTransferFilter::ReserveWithdraw(Wild(AllCounted(1)))]
				.try_into()
				.unwrap(),
			remote_xcm: Xcm(vec![ClearOrigin]),
		},
	);
}
