//! The Batch precompile runs one level deep.

mod common;

use common::*;
use pallet_evm_precompile_batch::{BatchPrecompileCall, LOG_SUBCALL_FAILED, LOG_SUBCALL_SUCCEEDED};
use peaq_runtime::Runtime;
use precompile_utils::solidity::codec::Address;
use sp_core::{H160, H256, U256};

const SENDER: H160 = H160::repeat_byte(0x11);

type BatchCall = BatchPrecompileCall<Runtime>;

fn batch() -> H160 {
	H160::from_low_u64_be(2053)
}

fn ext() -> sp_io::TestExternalities {
	let mut ext = new_ext();
	ext.execute_with(|| fund(&evm_account(SENDER), 1_000_000_000_000_000_000_000));
	ext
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
		let (ok, _) = evm_call(SENDER, batch(), empty_batch_all());
		assert!(ok, "a single level of Batch works");

		let input: Vec<u8> = BatchCall::batch_some {
			to: vec![Address(batch())].into(),
			value: vec![U256::zero()].into(),
			call_data: vec![empty_batch_all().into()].into(),
			gas_limit: vec![].into(),
		}
		.into();
		let info = evm_call_result(SENDER, batch(), input);

		assert!(info.exit_reason.is_succeed(), "batchSome itself succeeds");
		assert!(has_log(&info.logs, LOG_SUBCALL_FAILED, 0), "the inner Batch fails");
		assert!(!has_log(&info.logs, LOG_SUBCALL_SUCCEEDED, 0));
	});
}
