//! A stake is recorded only when the staked tokens are frozen.
//!
//! An account at MaxConsumers (16) cannot take the consumer reference that a first freeze needs.
//! Staking from such an account fails and records nothing. Every test runs with ED = 1 (mock
//! default) and ED = 0 (the peaq value).
//!
//! The refusal tests need debug assertions off (CI runs `--release`): with them on,
//! pallet_balances asserts on the failed consumer reference before the call returns.

use frame_support::{assert_noop, assert_ok};
use pallet_balances::Error as BalancesError;

use crate::{mock::*, CandidatePool, DelegatorState};

const COLLATOR: AccountId = 1;
const X: AccountId = 10;
const Y: AccountId = 11;
const B: Balance = 1_000;
const STAKE: Balance = 900;

fn with_ed<R>(ed: Balance, f: impl FnOnce() -> R) -> R {
	ExistentialDeposit::set(ed);
	let r = f();
	ExistentialDeposit::set(1);
	r
}

fn build() -> sp_io::TestExternalities {
	ExtBuilder::default()
		.with_balances(vec![(COLLATOR, 10_000), (X, B), (Y, B)])
		.with_collators(vec![(COLLATOR, 1_000)])
		.build()
}

/// Bring `who` to MaxConsumers (16) references, like 15 asset accounts + session keys.
fn fill_consumers(who: AccountId) {
	for _ in 0..16 {
		assert_ok!(System::inc_consumers(&who));
	}
	assert!(!System::can_inc_consumer(&who));
}

fn frozen(who: AccountId) -> Balance {
	System::account(who).data.frozen
}

fn locks(who: AccountId) -> Balance {
	pallet_balances::Locks::<Test>::get(who)
		.iter()
		.map(|l| l.amount)
		.max()
		.unwrap_or(0)
}

fn ordinary_account_stake_is_frozen(ed: Balance) {
	with_ed(ed, || {
		build().execute_with(|| {
			assert_ok!(StakePallet::join_delegators(RuntimeOrigin::signed(X), COLLATOR, STAKE));
			assert_eq!(frozen(X), STAKE);
			assert_noop!(
				Balances::transfer_allow_death(RuntimeOrigin::signed(X), Y, STAKE),
				sp_runtime::TokenError::Frozen
			);
		})
	})
}

fn delegator_at_max_consumers_is_refused(ed: Balance) {
	with_ed(ed, || {
		build().execute_with(|| {
			fill_consumers(X);
			assert_noop!(
				StakePallet::join_delegators(RuntimeOrigin::signed(X), COLLATOR, STAKE),
				BalancesError::<Test>::LiquidityRestrictions
			);
			assert!(DelegatorState::<Test>::get(X).is_none());
			assert_eq!(locks(X), 0);
			// After freeing one reference (like session.purge_keys) the account stakes normally.
			System::dec_consumers(&X);
			assert_ok!(StakePallet::join_delegators(RuntimeOrigin::signed(X), COLLATOR, STAKE));
			assert_eq!(frozen(X), STAKE);
		})
	})
}

fn candidate_at_max_consumers_is_refused(ed: Balance) {
	with_ed(ed, || {
		build().execute_with(|| {
			fill_consumers(X);
			assert_noop!(
				StakePallet::join_candidates(RuntimeOrigin::signed(X), STAKE),
				BalancesError::<Test>::LiquidityRestrictions
			);
			assert!(CandidatePool::<Test>::get(X).is_none());
			assert_eq!(locks(X), 0);
		})
	})
}

#[test]
fn ordinary_account_stake_is_frozen_ed1() {
	ordinary_account_stake_is_frozen(1)
}

#[test]
fn ordinary_account_stake_is_frozen_ed0() {
	ordinary_account_stake_is_frozen(0)
}

#[test]
#[cfg_attr(debug_assertions, ignore = "needs debug assertions off; run with --release")]
fn delegator_at_max_consumers_is_refused_ed1() {
	delegator_at_max_consumers_is_refused(1)
}

#[test]
#[cfg_attr(debug_assertions, ignore = "needs debug assertions off; run with --release")]
fn delegator_at_max_consumers_is_refused_ed0() {
	delegator_at_max_consumers_is_refused(0)
}

#[test]
#[cfg_attr(debug_assertions, ignore = "needs debug assertions off; run with --release")]
fn candidate_at_max_consumers_is_refused_ed1() {
	candidate_at_max_consumers_is_refused(1)
}

#[test]
#[cfg_attr(debug_assertions, ignore = "needs debug assertions off; run with --release")]
fn candidate_at_max_consumers_is_refused_ed0() {
	candidate_at_max_consumers_is_refused(0)
}
