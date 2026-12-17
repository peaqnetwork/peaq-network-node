//! Refuses blocks whose digest carries a Frontier pre-runtime log (`PreLog`).
//!
//! When a block has one, `pallet_ethereum`'s `on_initialize` runs the Ethereum transactions
//! inside it directly, without going through dispatch, so BaseFilter, safe mode and tx pause
//! never see them. Our collators never write this log, so any block that has one is refused
//! before it runs, both when a node imports it and when relay validators check it.

use frame_support::traits::ExecuteBlock;
use sp_runtime::{
	generic::Digest,
	traits::{Block as BlockT, Header as HeaderT},
	DigestItem,
};
use sp_std::marker::PhantomData;

/// Wraps a block executor and panics, which makes the block invalid, if the block has a
/// Frontier `PreLog`.
pub struct RejectFrontierPreLog<E>(PhantomData<E>);

impl<Block: BlockT, E: ExecuteBlock<Block>> ExecuteBlock<Block> for RejectFrontierPreLog<E> {
	fn execute_block(block: Block) {
		assert!(
			!has_frontier_pre_log(block.header().digest()),
			"blocks with a Frontier PreLog are not allowed"
		);
		E::execute_block(block)
	}
}

/// Any pre-runtime item under the Frontier engine id counts, whether or not it decodes, so a
/// malformed or duplicated log is refused too.
pub fn has_frontier_pre_log(digest: &Digest) -> bool {
	digest.logs().iter().any(
		|item| matches!(item, DigestItem::PreRuntime(id, _) if *id == fp_consensus::FRONTIER_ENGINE_ID),
	)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn only_frontier_pre_runtime_items_count() {
		let digest = |logs| Digest { logs };
		assert!(!has_frontier_pre_log(&digest(vec![])));
		assert!(!has_frontier_pre_log(&digest(vec![DigestItem::PreRuntime(*b"aura", vec![1])])));
		// What pallet_ethereum's on_finalize writes in every block.
		assert!(!has_frontier_pre_log(&digest(vec![DigestItem::Consensus(
			fp_consensus::FRONTIER_ENGINE_ID,
			vec![1],
		)])));
		assert!(has_frontier_pre_log(&digest(vec![
			DigestItem::PreRuntime(*b"aura", vec![1]),
			DigestItem::PreRuntime(fp_consensus::FRONTIER_ENGINE_ID, vec![]),
		])));
	}
}
