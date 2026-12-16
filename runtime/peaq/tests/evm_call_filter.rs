//! Signed accounts run EVM code through `Ethereum::transact`; the EVM pallet's `call`, `create`
//! and `create2` are not available to them.

mod common;

use common::*;
use frame_support::traits::Contains;
use pallet_evm::FeeCalculator;
use peaq_runtime::{BaseFilter, RuntimeCall, RuntimeOrigin};
use sp_core::{H160, H256, U256};
use sp_runtime::traits::Dispatchable;

const SOURCE: H160 = H160::repeat_byte(0x11);

fn evm_calls(max_fee_per_gas: U256) -> Vec<pallet_evm::Call<peaq_runtime::Runtime>> {
	vec![
		pallet_evm::Call::call {
			source: SOURCE,
			target: H160::from_low_u64_be(2050),
			input: vec![],
			value: U256::zero(),
			gas_limit: 1_000_000,
			max_fee_per_gas,
			max_priority_fee_per_gas: None,
			nonce: None,
			access_list: vec![],
		},
		pallet_evm::Call::create {
			source: SOURCE,
			init: vec![],
			value: U256::zero(),
			gas_limit: 1_000_000,
			max_fee_per_gas,
			max_priority_fee_per_gas: None,
			nonce: None,
			access_list: vec![],
		},
		pallet_evm::Call::create2 {
			source: SOURCE,
			init: vec![],
			salt: H256::zero(),
			value: U256::zero(),
			gas_limit: 1_000_000,
			max_fee_per_gas,
			max_priority_fee_per_gas: None,
			nonce: None,
			access_list: vec![],
		},
	]
}

#[test]
fn evm_call_create_and_create2_are_filtered() {
	for call in evm_calls(U256::zero()) {
		let call = RuntimeCall::EVM(call);
		assert!(!BaseFilter::contains(&call), "{call:?} passes the filter");
	}

	let withdraw = RuntimeCall::EVM(pallet_evm::Call::withdraw { address: SOURCE, value: 1 });
	assert!(BaseFilter::contains(&withdraw));
}

#[test]
fn signed_evm_call_is_refused() {
	new_ext().execute_with(|| {
		// The EVM pallet accepts a signed account whose first 20 bytes are the source address.
		let caller = account([0x11; 32]);
		fund(&evm_account(SOURCE), 1_000_000_000_000_000_000_000);
		let (min_gas_price, _) =
			<peaq_runtime::Runtime as pallet_evm::Config>::FeeCalculator::min_gas_price();
		for call in evm_calls(min_gas_price) {
			let result = RuntimeCall::EVM(call).dispatch(RuntimeOrigin::signed(caller.clone()));
			assert_eq!(
				result.map_err(|e| e.error),
				Err(frame_system::Error::<peaq_runtime::Runtime>::CallFiltered.into())
			);
		}
	});
}
