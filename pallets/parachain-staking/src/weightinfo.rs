//! The trait definition for the weights of extrinsics.

use frame_support::weights::Weight;

/// Weight functions needed for parachain_staking.
pub trait WeightInfo {
	fn on_initialize_no_action() -> Weight;
	fn force_new_round() -> Weight;
	fn set_max_selected_candidates(n: u32, m: u32) -> Weight;
	fn set_blocks_per_round() -> Weight;
	fn force_remove_candidate(n: u32, m: u32) -> Weight;
	fn join_candidates(n: u32, m: u32) -> Weight;
	fn init_leave_candidates(n: u32, m: u32) -> Weight;
	fn cancel_leave_candidates(n: u32, m: u32) -> Weight;
	fn execute_leave_candidates(n: u32, m: u32) -> Weight;
	fn candidate_stake_more(n: u32, m: u32, u: u32) -> Weight;
	fn candidate_stake_less(n: u32, m: u32) -> Weight;
	fn join_delegators(n: u32, m: u32) -> Weight;
	fn delegator_stake_more(n: u32, m: u32, u: u32) -> Weight;
	fn delegator_stake_less(n: u32, m: u32) -> Weight;
	fn revoke_delegation(n: u32, m: u32) -> Weight;
	fn leave_delegators(n: u32, m: u32) -> Weight;
	fn unlock_unstaked(u: u32) -> Weight;
	fn set_max_candidate_stake() -> Weight;
	fn set_commission(n: u32, m: u32) -> Weight;
	/// One payout block: one collator plus `n` of its delegators paid in `on_finalize`.
	fn payout_collator(n: u32) -> Weight;
	/// The block after the last payout: no author left to pay, so `on_finalize` clears the `n`
	/// `AtStake` snapshots that are left for the paid round.
	fn payout_cleanup(n: u32) -> Weight;
}
