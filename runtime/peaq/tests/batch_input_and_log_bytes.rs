//! The Batch precompile runs one level deep.

mod common;

use common::*;
use pallet_evm_precompile_batch::{BatchPrecompileCall, LOG_SUBCALL_FAILED, LOG_SUBCALL_SUCCEEDED};
use peaq_runtime::Runtime;
use precompile_utils::solidity::codec::Address;
use sp_core::{H160, H256, U256};

const SENDER: H160 = H160::repeat_byte(0x11);
/// An account with no code: a call to it succeeds.
const EOA: H160 = H160::repeat_byte(0x33);

type BatchCall = BatchPrecompileCall<Runtime>;

fn batch() -> H160 {
	H160::from_low_u64_be(2053)
}

fn ext() -> sp_io::TestExternalities {
	let mut ext = new_ext();
	ext.execute_with(|| fund(&evm_account(SENDER), 1_000_000_000_000_000_000_000));
	ext
}

fn batch_some_one_call(to: H160, call_data: Vec<u8>) -> Vec<u8> {
	BatchCall::batch_some {
		to: vec![Address(to)].into(),
		value: vec![U256::zero()].into(),
		call_data: vec![call_data.into()].into(),
		gas_limit: vec![].into(),
	}
	.into()
}

fn empty_batch_all() -> Vec<u8> {
	BatchCall::batch_all {
		to: vec![].into(),
		value: vec![].into(),
		call_data: vec![].into(),
		gas_limit: vec![].into(),
	}
	.into()
}

fn has_log(logs: &[ethereum::Log], topic: [u8; 32], index: u64) -> bool {
	logs.iter().any(|log| {
		log.topics.first() == Some(&H256(topic)) && U256::from_big_endian(&log.data) == index.into()
	})
}

#[test]
fn batch_inside_batch_fails() {
	ext().execute_with(|| {
		let info = evm_call_result(SENDER, batch(), batch_some_one_call(EOA, vec![]));
		assert!(
			has_log(&info.logs, LOG_SUBCALL_SUCCEEDED, 0),
			"a Batch subcall to an account works"
		);
		let identity = H160::from_low_u64_be(4);
		let info = evm_call_result(SENDER, batch(), batch_some_one_call(identity, vec![1]));
		assert!(
			has_log(&info.logs, LOG_SUBCALL_SUCCEEDED, 0),
			"a Batch subcall to a precompile works"
		);

		let info =
			evm_call_result(SENDER, batch(), batch_some_one_call(batch(), empty_batch_all()));

		assert!(info.exit_reason.is_succeed(), "batchSome itself succeeds");
		assert!(has_log(&info.logs, LOG_SUBCALL_FAILED, 0), "the inner Batch fails");
		assert!(!has_log(&info.logs, LOG_SUBCALL_SUCCEEDED, 0));
	});
}
