//! An XCM fee paid in PEAQ through the real `XcmConfig::Trader` must keep the ledger consistent:
//! after the trader hands the fee to `BlockRewardWrapper`, the sum of all balances equals
//! `TotalIssuance`.

mod common;

use common::*;
use peaq_primitives_xcm::Balance;
use peaq_runtime::{xcm_config::XcmConfig, Runtime, RuntimeCall};
use xcm::latest::prelude::*;
use xcm_executor::{traits::WeightTrader, XcmExecutor};

const PAYER: [u8; 32] = [1; 32];
const BENEFICIARY: [u8; 32] = [2; 32];
const NATIVE_WITHDRAW: Balance = 1_000_000_000_000_000_000;

fn local(id: [u8; 32]) -> Location {
	AccountId32 { network: None, id }.into()
}

// AC3: build the trader, buy weight with PEAQ, drop the trader. The trader issues the fee and
// hands it to `BlockRewardWrapper`; the sinks must end up with it without the ledger and
// `TotalIssuance` drifting apart.
#[test]
fn trader_fee_in_peaq_keeps_ledger_equal_to_issuance() {
	new_ext().execute_with(|| {
		<peaq_runtime::Balances as frame_support::traits::fungible::Mutate<_>>::mint_into(
			&account(PAYER),
			10 * NATIVE_WITHDRAW,
		)
		.unwrap();
		assert_eq!(ledger_total(), native_issuance());
		let pots_before = block_reward_pots();

		let ctx = XcmContext { origin: Some(local(PAYER)), message_id: [0; 32], topic: None };
		let payment: xcm_executor::AssetsInHolding = vec![(Here, NATIVE_WITHDRAW).into()].into();
		let mut trader = <XcmConfig as xcm_executor::Config>::Trader::new();
		let unused = trader
			.buy_weight(Weight::from_parts(1_000_000_000, 1024), payment, &ctx)
			.expect("PEAQ pays for execution");
		let fee = NATIVE_WITHDRAW - unused.fungible.get(&AssetId(Here.into())).copied().unwrap();
		assert!(fee > 0);
		drop(trader);

		assert_eq!(block_reward_pots() - pots_before, fee, "the sinks receive the fee");
		let (ledger, issuance) = (ledger_total(), native_issuance());
		assert_eq!(
			ledger,
			issuance,
			"ledger total and TotalIssuance differ by {} (fee={fee})",
			ledger as i128 - issuance as i128
		);
	});
}

// AC4: a whole XCM program paid in PEAQ from a local account.
#[test]
fn xcm_paid_in_peaq_keeps_ledger_equal_to_issuance_and_issues_once() {
	new_ext().execute_with(|| {
		let (payer, beneficiary) = (account(PAYER), account(BENEFICIARY));
		<peaq_runtime::Balances as frame_support::traits::fungible::Mutate<_>>::mint_into(
			&payer,
			10 * NATIVE_WITHDRAW,
		)
		.unwrap();
		assert_eq!(ledger_total(), native_issuance());
		let (payer_before, beneficiary_before, pots_before) =
			(native_balance(&payer), native_balance(&beneficiary), block_reward_pots());
		frame_system::Pallet::<Runtime>::reset_events();

		let mut hash = [0u8; 32];
		let outcome = XcmExecutor::<XcmConfig>::prepare_and_execute(
			local(PAYER),
			Xcm::<RuntimeCall>(vec![
				WithdrawAsset((Here, NATIVE_WITHDRAW).into()),
				BuyExecution { fees: (Here, NATIVE_WITHDRAW).into(), weight_limit: Unlimited },
				DepositAsset { assets: Wild(AllCounted(1)), beneficiary: local(BENEFICIARY) },
			]),
			&mut hash,
			Weight::MAX,
			Weight::zero(),
		);

		assert!(matches!(outcome, Outcome::Complete { .. }), "{outcome:?}");
		let paid = payer_before - native_balance(&payer);
		let deposited = native_balance(&beneficiary) - beneficiary_before;
		assert_eq!(paid, NATIVE_WITHDRAW);
		assert!(deposited < paid, "a fee was charged");
		assert_eq!(
			block_reward_pots() - pots_before,
			paid - deposited,
			"the sinks receive the fee"
		);
		let (ledger, issuance) = (ledger_total(), native_issuance());
		assert_eq!(
			ledger,
			issuance,
			"ledger total and TotalIssuance differ by {} (fee={})",
			ledger as i128 - issuance as i128,
			paid - deposited
		);
		assert_eq!(issued_events(), 1, "the fee is issued exactly once");
	});
}
