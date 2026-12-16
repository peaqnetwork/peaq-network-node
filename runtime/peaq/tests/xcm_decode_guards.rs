//! Limits on caller-chosen XCM bytes before they are decoded:
//! - the message queue drops a message longer than 8,192 bytes without decoding it;
//! - the weigher refuses a program whose `Transact` calls are together longer than 4,096 bytes,
//!   nested programs included, before it decodes a call;
//! - the xcm-utils precompile takes at most 4,096 bytes of message;
//! - signed origins cannot call the ink! contracts module.

mod common;

use common::*;
use cumulus_primitives_core::AggregateMessageOrigin;
use frame_support::{
	assert_noop,
	traits::{Contains, EnqueueMessage, ProcessMessage, ProcessMessageError, ServiceQueues},
	BoundedSlice,
};
use pallet_evm_precompile_xcm_utils::XcmUtilsPrecompileCall;
use parity_scale_codec::Encode;
use peaq_runtime::{
	xcm_config::{MaxTransactCallBytes, MaxXcmMessageBytes, Weigher, XcmConfig},
	BaseFilter, MessageQueue, Runtime, RuntimeCall, RuntimeEvent, RuntimeOrigin,
};
use sp_core::H160;
use sp_runtime::traits::Dispatchable;
use sp_weights::{Weight, WeightMeter};
use xcm::{latest::prelude::*, VersionedXcm};
use xcm_executor::traits::WeightBounds;

type PCall = XcmUtilsPrecompileCall<Runtime, XcmConfig>;
type Processor = <Runtime as pallet_message_queue::Config>::MessageProcessor;

const CALLER: H160 = H160::repeat_byte(0x11);

fn process(message: &[u8]) -> Result<bool, ProcessMessageError> {
	let mut meter = WeightMeter::with_limit(Weight::MAX);
	Processor::process_message(message, AggregateMessageOrigin::Parent, &mut meter, &mut [0u8; 32])
}

/// A `System::remark` whose encoding inside `Transact` takes exactly `size` bytes.
fn call_of_encoded_size(size: usize) -> RuntimeCall {
	(0..size)
		.map(|n| RuntimeCall::System(frame_system::Call::remark { remark: vec![0; n] }))
		.find(|call| {
			let double: xcm::DoubleEncoded<RuntimeCall> = call.encode().into();
			double.encoded_size() == size
		})
		.expect("some remark length hits the size")
}

fn transact(call: RuntimeCall) -> Instruction<RuntimeCall> {
	Transact {
		origin_kind: OriginKind::SovereignAccount,
		fallback_max_weight: None,
		call: call.encode().into(),
	}
}

fn weigh(message: Vec<Instruction<RuntimeCall>>) -> Result<Weight, ()> {
	<Weigher as WeightBounds<RuntimeCall>>::weight(&mut Xcm(message))
}

#[test]
fn limits_are_as_documented() {
	assert_eq!(MaxXcmMessageBytes::get(), 8192);
	assert_eq!(MaxTransactCallBytes::get(), 4096);
}

#[test]
fn message_queue_refuses_a_message_over_8192_bytes_before_decoding() {
	new_ext().execute_with(|| {
		// Bytes that are no XCM at all: the inner processor would report them as corrupt.
		assert_eq!(process(&[0xff; 8193]), Err(ProcessMessageError::Unsupported));
		assert_eq!(process(&[0xff; 8192]), Err(ProcessMessageError::Corrupt));
	});
}

#[test]
fn message_queue_drops_an_over_long_message_with_processing_failed() {
	new_ext().execute_with(|| {
		let message = vec![0xff; 8193];
		MessageQueue::enqueue_message(
			BoundedSlice::truncate_from(&message[..]),
			AggregateMessageOrigin::Parent,
		);
		MessageQueue::service_queues(Weight::MAX);
		let failed = frame_system::Pallet::<Runtime>::events().into_iter().any(|record| {
			matches!(
				record.event,
				RuntimeEvent::MessageQueue(pallet_message_queue::Event::ProcessingFailed {
					origin: AggregateMessageOrigin::Parent,
					error: ProcessMessageError::Unsupported,
					..
				})
			)
		});
		assert!(failed, "no ProcessingFailed {{ error: Unsupported }} event");
	});
}

#[test]
fn weigher_takes_transact_calls_up_to_4096_bytes() {
	new_ext().execute_with(|| {
		assert!(weigh(vec![transact(call_of_encoded_size(4096))]).is_ok());
		assert_eq!(weigh(vec![transact(call_of_encoded_size(4097))]), Err(()));
	});
}

#[test]
fn weigher_adds_up_all_transact_calls() {
	new_ext().execute_with(|| {
		let half = call_of_encoded_size(2049);
		assert_eq!(weigh(vec![transact(half.clone()), transact(half)]), Err(()));
	});
}

#[test]
fn weigher_counts_transact_calls_in_nested_programs() {
	new_ext().execute_with(|| {
		let big = call_of_encoded_size(4097);
		assert_eq!(weigh(vec![SetAppendix(Xcm(vec![transact(big.clone())]))]), Err(()));
		assert_eq!(weigh(vec![SetErrorHandler(Xcm(vec![transact(big.clone())]))]), Err(()));
		assert_eq!(
			weigh(vec![ExecuteWithOrigin {
				descendant_origin: None,
				xcm: Xcm(vec![SetAppendix(Xcm(vec![transact(big)]))]),
			}]),
			Err(())
		);
	});
}

#[test]
fn weigher_gives_a_small_message_the_same_weight_as_before() {
	new_ext().execute_with(|| {
		let message = vec![ClearOrigin, transact(call_of_encoded_size(100)), ClearOrigin];
		let inner = <xcm_builder::FixedWeightBounds<
			peaq_runtime::xcm_config::UnitWeightCost,
			RuntimeCall,
			peaq_runtime::xcm_config::MaxInstructions,
		> as WeightBounds<RuntimeCall>>::weight(&mut Xcm(message.clone()));
		assert!(inner.is_ok());
		assert_eq!(weigh(message), inner);
	});
}

fn weight_message(message: Vec<u8>) -> (bool, String) {
	let (ok, out) = evm_call(
		CALLER,
		xcm_utils_precompile(),
		PCall::weight_message { message: message.into() }.into(),
	);
	(ok, String::from_utf8_lossy(&out).into_owned())
}

#[test]
fn xcm_utils_precompile_takes_at_most_4096_bytes() {
	new_ext().execute_with(|| {
		fund(&evm_account(CALLER), 1_000_000_000_000_000_000_000);
		let (ok, reason) = weight_message(vec![0xff; 4097]);
		assert!(!ok);
		assert!(reason.contains("too large"), "unexpected revert: {reason}");

		// 4,096 bytes pass the length check and fail later, when they are decoded.
		let (ok, reason) = weight_message(vec![0xff; 4096]);
		assert!(!ok);
		assert!(!reason.contains("too large"), "4096 bytes were refused for their length");

		// A real message still works.
		let message = VersionedXcm::<()>::V5(Xcm(vec![ClearOrigin])).encode();
		let (ok, _) = weight_message(message);
		assert!(ok);
	});
}

#[test]
fn contracts_calls_are_filtered_for_signed_origins() {
	new_ext().execute_with(|| {
		let call = RuntimeCall::Contracts(pallet_contracts::Call::upload_code {
			code: vec![],
			storage_deposit_limit: None,
			determinism: pallet_contracts::Determinism::Enforced,
		});
		assert!(!BaseFilter::contains(&call));
		let who = account([7; 32]);
		fund(&who, 1_000_000_000_000_000_000_000);
		assert_noop!(
			call.dispatch(RuntimeOrigin::signed(who)),
			frame_system::Error::<Runtime>::CallFiltered
		);
	});
}
