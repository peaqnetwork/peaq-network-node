//! Refuses blocks whose digest carries a Frontier pre-runtime log (`PreLog`).
//!
//! When a block has one, `pallet_ethereum`'s `on_initialize` runs the Ethereum transactions
//! inside it directly, without going through dispatch, so BaseFilter, safe mode and tx pause
//! never see them. Our collators never write this log, so any block that has one is rejected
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
			"blocks with a Frontier PreLog are rejected"
		);
		E::execute_block(block)
	}
}

/// Any pre-runtime item under the Frontier engine id counts, whether or not it decodes, so a
/// malformed or duplicated log is rejected too.
pub fn has_frontier_pre_log(digest: &Digest) -> bool {
	digest.logs().iter().any(
		|item| matches!(item, DigestItem::PreRuntime(id, _) if *id == fp_consensus::FRONTIER_ENGINE_ID),
	)
}

#[cfg(test)]
mod tests {
	use super::*;
	use sp_runtime::{generic, traits::BlakeTwo256, OpaqueExtrinsic};
	use std::cell::Cell;

	type TestBlock = generic::Block<generic::Header<u32, BlakeTwo256>, OpaqueExtrinsic>;

	thread_local! {
		static EXECUTED: Cell<bool> = const { Cell::new(false) };
	}

	struct RecordExecuted;
	impl ExecuteBlock<TestBlock> for RecordExecuted {
		fn execute_block(_: TestBlock) {
			EXECUTED.with(|e| e.set(true));
		}
	}

	fn block_with(logs: Vec<DigestItem>) -> TestBlock {
		let header = generic::Header::new(
			1,
			Default::default(),
			Default::default(),
			Default::default(),
			Digest { logs },
		);
		TestBlock::new(header, vec![])
	}

	#[test]
	fn executes_blocks_without_a_pre_log() {
		EXECUTED.with(|e| e.set(false));
		RejectFrontierPreLog::<RecordExecuted>::execute_block(block_with(vec![
			DigestItem::PreRuntime(*b"aura", vec![1]),
		]));
		assert!(EXECUTED.with(|e| e.get()));
	}

	#[test]
	fn rejects_a_pre_log_before_executing() {
		EXECUTED.with(|e| e.set(false));
		let block =
			block_with(vec![DigestItem::PreRuntime(fp_consensus::FRONTIER_ENGINE_ID, vec![])]);
		let outcome = std::panic::catch_unwind(|| {
			RejectFrontierPreLog::<RecordExecuted>::execute_block(block)
		});
		assert!(outcome.is_err());
		assert!(!EXECUTED.with(|e| e.get()));
	}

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
