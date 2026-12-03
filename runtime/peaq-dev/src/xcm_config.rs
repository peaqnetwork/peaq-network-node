use super::{
	AccountId, AllPalletsWithSystem, Assets, Balance, Balances, BlockReward, GetNativeAssetId,
	MessageQueue, ParachainInfo, ParachainSystem, PeaqPotAccount, PolkadotXcm, Runtime,
	RuntimeBlockWeights, RuntimeCall, RuntimeEvent, RuntimeOrigin, StorageAssetId, WeightToFee,
	XcAssetConfig, XcmpQueue,
};
use crate::{NegativeImbalance, PeaqAssetLocationIdConverter, Treasury};
use cumulus_primitives_core::{AggregateMessageOrigin, ParaId};
use frame_support::{
	parameter_types,
	traits::{
		fungible::Credit, fungibles, Contains, Equals, Everything, Imbalance, Nothing,
		OnUnbalanced, TransformOrigin,
	},
};
use frame_system::EnsureRoot;
use orml_traits::location::{RelativeReserveProvider, Reserve};
use orml_xcm_support::{DisabledParachainFee, MultiNativeAsset};
use pallet_xcm::XcmPassthrough;
use parachains_common::{
	message_queue::{NarrowOriginToSibling, ParaIdToSibling},
	xcm_config::ParentRelayOrSiblingParachains,
};
use polkadot_parachain::primitives::Sibling;
use polkadot_runtime_common::xcm_sender::{ExponentialPrice, NoPriceForMessageDelivery};
use runtime_common::{AccountIdToLocation, FixedRateOfForeignAsset};
use sp_runtime::{
	traits::{ConstU32, Convert, MaybeEquivalence},
	Perbill,
};
use sp_weights::Weight;
use xcm::{
	latest::{prelude::*, Asset},
	v4::NetworkId as OldNetworkId,
};
use xcm_builder::{
	AccountId32Aliases, AllowKnownQueryResponses, AllowSubscriptionsFrom,
	AllowTopLevelPaidExecutionFrom, ConvertedConcreteId, DescribeAllTerminal, DescribeFamily,
	EnsureXcmOrigin, FixedWeightBounds, FrameTransactionalProcessor, FungibleAdapter,
	FungiblesAdapter, HashedDescription, IsConcrete, NoChecking, ParentAsSuperuser, ParentIsPreset,
	RelayChainAsNative, SendXcmFeeToAccount, SiblingParachainAsNative, SiblingParachainConvertsVia,
	SignedAccountId32AsNative, SignedToAccountId32, SovereignSignedViaLocation, TakeRevenue,
	TakeWeightCredit, TrailingSetTopicAsId, UsingComponents, WithComputedOrigin,
	XcmFeeManagerFromComponents,
};
use xcm_executor::{traits::JustTry, XcmExecutor};

use frame_support::pallet_prelude::Get;
use sp_runtime::traits::Zero;
use sp_std::marker::PhantomData;
use xcm_executor::traits::MatchesFungibles;

parameter_types! {
	pub RelayNetwork: NetworkId = OldNetworkId::Rococo.into();
	pub RelayChainOrigin: RuntimeOrigin = cumulus_pallet_xcm::Origin::Relay.into();
	pub UniversalLocation: InteriorLocation =
		[GlobalConsensus(RelayNetwork::get()), Parachain(ParachainInfo::parachain_id().into())].into();
	pub PeaqLocation: Location = Here.into_location();
	pub DummyCheckingAccount: AccountId = PolkadotXcm::check_account();
	pub TreasuryAccount: AccountId = Treasury::account_id();
}

/// Type for specifying how a `Location` can be converted into an `AccountId`. This is used
/// when determining ownership of accounts for asset transacting and when attempting to use XCM
/// `Transact` in order to determine the dispatch Origin.
pub type LocationToAccountId = (
	// The parent (Relay-chain) origin converts to the parent `AccountId`.
	ParentIsPreset<AccountId>,
	// Sibling parachain origins convert to AccountId via the `ParaId::into`.
	SiblingParachainConvertsVia<Sibling, AccountId>,
	// Straight up local `AccountId32` origins just alias directly to `AccountId`.
	AccountId32Aliases<RelayNetwork, AccountId>,
	// Generate remote accounts according to polkadot standards
	HashedDescription<AccountId, DescribeFamily<DescribeAllTerminal>>,
);

/// XCM from myself to myself
/// Means for transacting the native currency on this chain.
pub type CurrencyTransactor = FungibleAdapter<
	// Use this currency:
	Balances,
	// Use this currency when it is a fungible asset matching the given location or name:
	IsConcrete<SelfReserveLocation>,
	// Convert an XCM Location into a local account id:
	LocationToAccountId,
	// Our chain's account ID type (we can't get away without mentioning it explicitly):
	AccountId,
	// We don't track any teleports of `Balances`.
	(),
>;

/// Used to deposit XCM fees into a destination account.
///
/// Only handles fungible assets for now.
/// If for any reason taking of the fee fails, it will be burned and and error trace will be
/// printed.
pub struct XcmFungibleFeeHandler<AccountId, Matcher, Assets, FeeDestination>(
	sp_std::marker::PhantomData<(AccountId, Matcher, Assets, FeeDestination)>,
);
impl<
		AccountId: Eq,
		Assets: fungibles::Mutate<AccountId>,
		Matcher: MatchesFungibles<Assets::AssetId, Assets::Balance>,
		FeeDestination: Get<AccountId>,
	> TakeRevenue for XcmFungibleFeeHandler<AccountId, Matcher, Assets, FeeDestination>
{
	fn take_revenue(revenue: Asset) {
		match Matcher::matches_fungibles(&revenue) {
			Ok((asset_id, amount)) =>
				if amount > Zero::zero() {
					if let Err(error) =
						Assets::mint_into(asset_id.clone(), &FeeDestination::get(), amount)
					{
						log::error!(
							target: "xcm::weight",
							"XcmFeeHandler::take_revenue failed when minting asset: {:?}", error,
						);
					} else {
						log::trace!(
							target: "xcm::weight",
							"XcmFeeHandler::take_revenue took {:?} of asset Id {:?}",
							amount, asset_id,
						);
					}
				},
			Err(_) => {
				log::error!(
					target: "xcm::weight",
					"XcmFeeHandler:take_revenue failed to match fungible asset, it has been burned."
				);
			},
		}
	}
}

/// Means for transacting assets besides the native currency on this chain.
pub type FungiblesTransactor = FungiblesAdapter<
	// Use this fungibles implementation:
	Assets,
	// Use this currency when it is a fungible asset matching the given location or name:
	ConvertedConcreteId<StorageAssetId, Balance, PeaqAssetLocationIdConverter, JustTry>,
	// Convert an XCM Location into a local account id:
	LocationToAccountId,
	// Our chain's account ID type (we can't get away without mentioning it explicitly):
	AccountId,
	// We don't support teleport so no need to check any assets.
	NoChecking,
	// We don't support teleport so this is just a dummy account.
	DummyCheckingAccount,
>;

/// Means for transacting assets on this chain.
pub type AssetTransactors = (CurrencyTransactor, FungiblesTransactor);

/// This is the type we use to convert an (incoming) XCM origin into a local `Origin` instance,
/// ready for dispatching a transaction with Xcm's `Transact`. There is an `OriginKind` which can
/// biases the kind of local `Origin` it will become.
pub type XcmOriginToTransactDispatchOrigin = (
	// Sovereign account converter; this attempts to derive an `AccountId` from the origin location
	// using `LocationToAccountId` and then turn that into the usual `Signed` origin. Useful for
	// foreign chains who want to have a local sovereign account on this chain which they control.
	SovereignSignedViaLocation<LocationToAccountId, RuntimeOrigin>,
	// Native converter for Relay-chain (Parent) location; will converts to a `Relay` origin when
	// recognized.
	RelayChainAsNative<RelayChainOrigin, RuntimeOrigin>,
	// Native converter for sibling Parachains; will convert to a `SiblingPara` origin when
	// recognized.
	SiblingParachainAsNative<cumulus_pallet_xcm::Origin, RuntimeOrigin>,
	// Superuser converter for the Relay-chain (Parent) location. This will allow it to issue a
	// transaction from the Root origin.
	ParentAsSuperuser<RuntimeOrigin>,
	// Native signed account converter; this just converts an `AccountId32` origin into a normal
	// `Origin::Signed` origin of the same 32-byte value.
	SignedAccountId32AsNative<RelayNetwork, RuntimeOrigin>,
	// Xcm origins can be represented natively under the Xcm pallet's Xcm origin.
	XcmPassthrough<RuntimeOrigin>,
);

/// A call filter for the XCM Transact instruction. This is a temporary measure until we properly
/// account for proof size weights.
pub struct SafeCallFilter;
impl SafeCallFilter {
	// 1. RuntimeCall::EVM(..) & RuntimeCall::Ethereum(..) have to be prohibited since we cannot
	//    measure PoV size properly
	// 2. RuntimeCall::Contracts(..) can be allowed, but it hasn't been tested properly yet.

	/// Checks whether the base (non-composite) call is allowed to be executed via `Transact` XCM
	/// instruction.
	pub fn allow_base_call(call: &RuntimeCall) -> bool {
		matches!(
			call,
			RuntimeCall::System(..) |
				RuntimeCall::Balances(..) |
				RuntimeCall::Vesting(..) |
				RuntimeCall::Assets(..) |
				RuntimeCall::PolkadotXcm(..) |
				RuntimeCall::Session(..) |
				RuntimeCall::Multisig(
					pallet_multisig::Call::approve_as_multi { .. } |
						pallet_multisig::Call::cancel_as_multi { .. },
				)
		)
	}
	/// Checks whether composite call is allowed to be executed via `Transact` XCM instruction.
	///
	/// Each composite call's subcalls are checked against base call filter. No nesting of composite
	/// calls is allowed.
	pub fn allow_composite_call(call: &RuntimeCall) -> bool {
		match call {
			RuntimeCall::Utility(pallet_utility::Call::batch { calls, .. }) =>
				calls.iter().all(Self::allow_base_call),
			RuntimeCall::Utility(pallet_utility::Call::batch_all { calls, .. }) =>
				calls.iter().all(Self::allow_base_call),
			RuntimeCall::Utility(pallet_utility::Call::as_derivative { call, .. }) =>
				Self::allow_base_call(call),
			RuntimeCall::Multisig(pallet_multisig::Call::as_multi_threshold_1 { call, .. }) =>
				Self::allow_base_call(call),
			RuntimeCall::Multisig(pallet_multisig::Call::as_multi { call, .. }) =>
				Self::allow_base_call(call),
			_ => false,
		}
	}
}

impl Contains<RuntimeCall> for SafeCallFilter {
	fn contains(call: &RuntimeCall) -> bool {
		Self::allow_base_call(call) || Self::allow_composite_call(call)
	}
}

parameter_types! {
	// One XCM operation is 1_000_000_000 weight - almost certainly a conservative estimate.
	pub const UnitWeightCost: Weight = Weight::from_parts(1_000_000_000, 1024);
	pub const MaxInstructions: u32 = 100;
}

pub struct ParentOrParentsPlurality;
impl Contains<Location> for ParentOrParentsPlurality {
	fn contains(location: &Location) -> bool {
		matches!(location.unpack(), (1, []) | (1, [Plurality { .. }]))
	}
}

// Used to handle XCM fee deposit into treasury account
pub type PeaqXcmFungibleFeeHandler = XcmFungibleFeeHandler<
	AccountId,
	ConvertedConcreteId<StorageAssetId, Balance, PeaqAssetLocationIdConverter, JustTry>,
	Assets,
	PeaqPotAccount,
>;

// Make the wrapper for the BlockReward
// Put here because NegativeImbalance::new is not implemented in the standard NegativeImbalance
// trait
//
// The fee arrives as a fungible `Credit` and leaves as a `NegativeImbalance` of the same amount.
// The `Credit` is forgotten rather than dropped, so the `NegativeImbalance` is the only copy of
// the fee and total issuance stays equal to the sum of balances.
// This is exact only because `Credit<AccountId, Balances>` and `NegativeImbalance` belong to the
// same `Balances` instance and adjust the same `TotalIssuance`. polkadot-sdk stable2603 has
// `UnsafeConstructorDestructor::forget_imbalance` for this (used in peaq-network-node commit
// 9ddfdacd on the stable2603 branch); stable2503 does not.
pub struct BlockRewardWrapper;
impl OnUnbalanced<Credit<AccountId, Balances>> for BlockRewardWrapper {
	fn on_unbalanceds(mut fees_then_tips: impl Iterator<Item = Credit<AccountId, Balances>>) {
		if let Some(fees) = fees_then_tips.next() {
			let amount = fees.peek();
			core::mem::forget(fees);
			<BlockReward as OnUnbalanced<_>>::on_unbalanced(NegativeImbalance::new(amount));
		}
	}

	fn on_unbalanced(amount: Credit<AccountId, Balances>) {
		Self::on_unbalanceds(Some(amount).into_iter());
	}
}

pub type Trader = (
	UsingComponents<WeightToFee, SelfReserveLocation, AccountId, Balances, BlockRewardWrapper>,
	FixedRateOfForeignAsset<XcAssetConfig, PeaqXcmFungibleFeeHandler>,
);

pub type Barrier = TrailingSetTopicAsId<(
	TakeWeightCredit,
	// Expected responses are OK.
	AllowKnownQueryResponses<PolkadotXcm>,
	// Allow XCMs with some computed origins to pass through.
	WithComputedOrigin<
		(
			// If the message is one that immediately attempts to pay for execution, then
			// allow it.
			AllowTopLevelPaidExecutionFrom<Everything>,
			// Subscriptions for version tracking are OK.
			AllowSubscriptionsFrom<ParentRelayOrSiblingParachains>,
		),
		UniversalLocation,
		ConstU32<8>,
	>,
)>;

parameter_types! {
	/// Most bytes that the encoded calls of all `Transact` instructions of one XCM program may
	/// have together. Programs nested in `SetErrorHandler`, `SetAppendix` and
	/// `ExecuteWithOrigin` count too.
	pub const MaxTransactCallBytes: u32 = 4096;
}

/// Encoded size of the calls of all `Transact` instructions, nested programs included.
///
/// Nothing is decoded here: a `DoubleEncoded` call encodes as its bytes behind a compact
/// length, so the result is the length of the call plus 1 to 5 bytes per `Transact`.
fn transact_call_bytes<Call>(instructions: &[Instruction<Call>]) -> usize {
	instructions.iter().fold(0usize, |sum, instruction| {
		sum.saturating_add(match instruction {
			Transact { call, .. } => parity_scale_codec::Encode::encoded_size(call),
			SetErrorHandler(xcm) | SetAppendix(xcm) | ExecuteWithOrigin { xcm, .. } =>
				transact_call_bytes(&xcm.0),
			_ => 0,
		})
	})
}

/// Weigher that refuses a program whose `Transact` calls are together longer than `MaxBytes`,
/// before the inner weigher runs.
///
/// The inner weigher decodes every `Transact` call to read its weight, and it runs before the
/// barrier. The call is bytes that the sender chose, and the XCM decoder of the pinned SDK
/// does not bound the instructions of a message nested in it (it counts them in a `u8`), so
/// the length of the calls is bounded here.
pub struct BoundedTransactWeigher<Inner, MaxBytes>(PhantomData<(Inner, MaxBytes)>);
impl<Call, Inner: xcm_executor::traits::WeightBounds<Call>, MaxBytes: Get<u32>>
	xcm_executor::traits::WeightBounds<Call> for BoundedTransactWeigher<Inner, MaxBytes>
{
	fn weight(message: &mut Xcm<Call>) -> Result<Weight, ()> {
		if transact_call_bytes(&message.0) > MaxBytes::get() as usize {
			return Err(())
		}
		Inner::weight(message)
	}

	fn instr_weight(instruction: &mut Instruction<Call>) -> Result<Weight, ()> {
		if transact_call_bytes(core::slice::from_ref(instruction)) > MaxBytes::get() as usize {
			return Err(())
		}
		Inner::instr_weight(instruction)
	}
}

pub type Weigher = BoundedTransactWeigher<
	FixedWeightBounds<UnitWeightCost, RuntimeCall, MaxInstructions>,
	MaxTransactCallBytes,
>;

pub struct XcmConfig;

impl xcm_executor::Config for XcmConfig {
	type RuntimeCall = RuntimeCall;
	type CallDispatcher = RuntimeCall;
	type XcmSender = XcmRouter;
	type AssetTransactor = AssetTransactors;
	type OriginConverter = XcmOriginToTransactDispatchOrigin;
	type IsReserve = MultiNativeAsset<AbsoluteAndRelativeReserveProvider<PeaqLocationAbsolute>>;
	// type IsReserve = Everything;
	type IsTeleporter = ();
	type UniversalLocation = UniversalLocation;
	type Barrier = Barrier;
	type Weigher = Weigher;
	type Trader = Trader;

	type ResponseHandler = PolkadotXcm;
	type AssetTrap = PolkadotXcm;
	type AssetClaims = PolkadotXcm;
	type SubscriptionService = PolkadotXcm;

	type PalletInstancesInfo = AllPalletsWithSystem;
	type MaxAssetsIntoHolding = ConstU32<64>;
	type AssetLocker = ();
	type AssetExchanger = ();
	// Only Root sends without paying a delivery fee: it has no account to pay from. Asset Hub also
	// waives the relay chain and system parachains; here they pay like any other origin, from the
	// assets their message holds.
	type FeeManager = XcmFeeManagerFromComponents<
		Equals<RootLocation>,
		SendXcmFeeToAccount<Self::AssetTransactor, TreasuryAccount>,
	>;
	type MessageExporter = ();
	type UniversalAliases = Nothing;
	type SafeCallFilter = SafeCallFilter;
	type Aliasers = Nothing;

	type TransactionalProcessor = FrameTransactionalProcessor;

	type HrmpChannelAcceptedHandler = ();
	type HrmpChannelClosingHandler = ();
	type HrmpNewChannelOpenRequestHandler = ();
	type XcmEventEmitter = ();
	type XcmRecorder = ();
}

/// Converts a signed local origin into its `AccountId32` location. Used for local XCM execution
/// (`ExecuteXcmOrigin`); raw sends (`SendXcmOrigin`) do not accept it.
pub type LocalOriginToLocation = SignedToAccountId32<RuntimeOrigin, AccountId, RelayNetwork>;

/// Units of the relay chain token, as Rococo defines them (ROC, 12 decimals). Not the same as the
/// runtime's `CENTS` and `MILLICENTS`, which are amounts of the native token.
const RELAY_UNITS: Balance = 1_000_000_000_000;
const RELAY_CENTS: Balance = RELAY_UNITS / 30_000;
const RELAY_MILLICENTS: Balance = RELAY_CENTS / 1_000;

parameter_types! {
	/// Delivery fees to the relay chain are paid in the relay chain token.
	pub const FeeAssetId: AssetId = AssetId(Location::parent());
	/// Same as Rococo Asset Hub charges for a message to the relay chain.
	pub const ToParentBaseDeliveryFee: u128 = 3 * RELAY_CENTS;
	pub const ToParentByteFee: u128 = RELAY_MILLICENTS;
	pub const RootLocation: Location = Location::here();
}

/// The price of a message to the relay chain.
pub type PriceForParentDelivery =
	ExponentialPrice<FeeAssetId, ToParentBaseDeliveryFee, ToParentByteFee, ParachainSystem>;

/// The means for routing XCM messages which are not for local execution into the right message
/// queues.
pub type XcmRouter = (
	// Two routers - use UMP to communicate with the relay chain. The delivery fee rises while the
	// upward queue is backed up:
	cumulus_primitives_utility::ParentAsUmp<ParachainSystem, PolkadotXcm, PriceForParentDelivery>,
	// ..and XCMP to communicate with the sibling chains.
	XcmpQueue,
);

#[cfg(feature = "runtime-benchmarks")]
parameter_types! {
	pub ReachableDestBench: Option<Location> = Some(Parent.into());
}

impl pallet_xcm::Config for Runtime {
	type RuntimeEvent = RuntimeEvent;
	// Only Root may send an arbitrary XCM: `()` converts no origin, and `EnsureXcmOrigin` maps Root
	// to `Here`. Signed accounts, directly or through the xcm-utils precompile's `xcmSend`, get
	// `BadOrigin`. Cross-chain transfers do not go through this origin.
	type SendXcmOrigin = EnsureXcmOrigin<RuntimeOrigin, ()>;
	type XcmRouter = XcmRouter;
	type ExecuteXcmOrigin = EnsureXcmOrigin<RuntimeOrigin, LocalOriginToLocation>;
	type XcmExecuteFilter = Nothing;
	type XcmExecutor = XcmExecutor<XcmConfig>;
	type XcmTeleportFilter = Nothing;
	type XcmReserveTransferFilter = Everything;
	type Weigher = Weigher;
	type RuntimeOrigin = RuntimeOrigin;
	type RuntimeCall = RuntimeCall;
	const VERSION_DISCOVERY_QUEUE_SIZE: u32 = 100;
	type AdvertisedXcmVersion = pallet_xcm::CurrentXcmVersion;

	type UniversalLocation = UniversalLocation;
	type Currency = Balances;
	type CurrencyMatcher = ();
	type TrustedLockers = ();
	type SovereignAccountOf = LocationToAccountId;
	type MaxLockers = ConstU32<8>;
	type WeightInfo = crate::weights::pallet_xcm::WeightInfo<Runtime>;

	type AdminOrigin = EnsureRoot<AccountId>;
	type MaxRemoteLockConsumers = ConstU32<0>;
	type RemoteLockConsumerIdentifier = ();
	type AuthorizedAliasConsideration = ();
}

impl cumulus_pallet_xcm::Config for Runtime {
	type RuntimeEvent = RuntimeEvent;
	type XcmExecutor = XcmExecutor<XcmConfig>;
}

impl cumulus_pallet_xcmp_queue::Config for Runtime {
	type RuntimeEvent = RuntimeEvent;
	type ChannelInfo = ParachainSystem;
	type VersionWrapper = PolkadotXcm;
	type XcmpQueue = TransformOrigin<MessageQueue, AggregateMessageOrigin, ParaId, ParaIdToSibling>;
	type MaxInboundSuspended = ConstU32<1_000>;
	type ControllerOrigin = EnsureRoot<AccountId>;
	type ControllerOriginConverter = XcmOriginToTransactDispatchOrigin;
	type PriceForSiblingDelivery = NoPriceForMessageDelivery<ParaId>;
	type WeightInfo = ();

	type MaxActiveOutboundChannels = ConstU32<128>;
	// Most on-chain HRMP channels are configured to use 102400 bytes of max message size, so we
	// need to set the page size larger than that until we reduce the channel size on-chain.
	type MaxPageSize = MessageQueueHeapSize;
}

// For migration
impl cumulus_pallet_xcmp_queue::migration::v5::V5Config for Runtime {
	// This must be the same as the `ChannelInfo` from the `Config`:
	type ChannelList = ParachainSystem;
}

parameter_types! {
	pub const MaxAssetsForTransfer: usize = 2;
	pub PeaqLocationAbsolute: Location = Location {
		parents: 1,
		interior: [
			Parachain(ParachainInfo::parachain_id().into())
		].into()
	};
	// This is how we are going to detect whether the asset is a Reserve asset
	// This however is the chain part only
	pub SelfReserveLocation: Location = Location::here();
}

/// `Asset` reserve location provider. It's based on `RelativeReserveProvider` and in
/// addition will convert self absolute location to relative location.
pub struct AbsoluteAndRelativeReserveProvider<AbsoluteLocation>(PhantomData<AbsoluteLocation>);
impl<AbsoluteLocation: Get<Location>> Reserve
	for AbsoluteAndRelativeReserveProvider<AbsoluteLocation>
{
	fn reserve(asset: &Asset) -> Option<Location> {
		RelativeReserveProvider::reserve(asset).map(|reserve_location| {
			if reserve_location == AbsoluteLocation::get() {
				Location::here()
			} else {
				reserve_location
			}
		})
	}
}

/// Convert `AssetId` to optional `Location`. The impl is a wrapper
pub struct AssetIdConvert;
impl Convert<StorageAssetId, Option<Location>> for AssetIdConvert {
	fn convert(asset_id: StorageAssetId) -> Option<Location> {
		PeaqAssetLocationIdConverter::convert_back(&asset_id)
	}
}

impl orml_xtokens::Config for Runtime {
	type RuntimeEvent = RuntimeEvent;
	type Balance = Balance;
	type CurrencyId = StorageAssetId;
	type CurrencyIdConvert = AssetIdConvert;
	type AccountIdToLocation = AccountIdToLocation;
	type SelfLocation = PeaqLocation;
	type XcmExecutor = XcmExecutor<XcmConfig>;
	type Weigher = Weigher;
	type BaseXcmWeight = UnitWeightCost;
	type MaxAssetsForTransfer = MaxAssetsForTransfer;

	type MinXcmFee = DisabledParachainFee;
	type LocationsFilter = Everything;
	type ReserveProvider = AbsoluteAndRelativeReserveProvider<PeaqLocationAbsolute>;
	type UniversalLocation = UniversalLocation;

	type RateLimiter = ();
	type RateLimiterId = ();
}

impl xc_asset_config::Config for Runtime {
	type RuntimeEvent = RuntimeEvent;
	type AssetId = StorageAssetId;
	type NativeAssetId = GetNativeAssetId;
	type NativeAssetLocation = SelfReserveLocation;
	type ManagerOrigin = EnsureRoot<AccountId>;
	type WeightInfo = xc_asset_config::weights::SubstrateWeight<Self>;
}

parameter_types! {
	/// The maximum number of stale pages (i.e. of overweight messages) allowed before culling
	/// can happen. Once there are more stale pages than this, then historical pages may be
	/// dropped, even if they contain unprocessed overweight messages.
	pub const MessageQueueMaxStale: u32 = 8;
	/// The size of the page; this implies the maximum message size which can be sent.
	///
	/// A good value depends on the expected message sizes, their weights, the weight that is
	/// available for processing them and the maximal needed message size. The maximal message
	/// size is slightly lower than this as defined by [`MaxMessageLenOf`].
	pub const MessageQueueHeapSize: u32 = 128 * 1048;

	pub MessageQueueServiceWeight: Weight =
		Perbill::from_percent(25) * RuntimeBlockWeights::get().max_block;
}

parameter_types! {
	/// Longest XCM message, in bytes, that the message queue hands to the XCM executor.
	pub const MaxXcmMessageBytes: u32 = 8192;
}

/// Message processor that refuses a message longer than `MaxBytes` before anything of it is
/// decoded. The message queue drops such a message as a permanent error
/// (`ProcessingFailed` with `Unsupported`).
pub struct BoundedLengthProcessor<Inner, MaxBytes>(PhantomData<(Inner, MaxBytes)>);
impl<Inner: frame_support::traits::ProcessMessage, MaxBytes: Get<u32>>
	frame_support::traits::ProcessMessage for BoundedLengthProcessor<Inner, MaxBytes>
{
	type Origin = Inner::Origin;

	fn process_message(
		message: &[u8],
		origin: Self::Origin,
		meter: &mut sp_weights::WeightMeter,
		id: &mut [u8; 32],
	) -> Result<bool, frame_support::traits::ProcessMessageError> {
		if message.len() > MaxBytes::get() as usize {
			return Err(frame_support::traits::ProcessMessageError::Unsupported)
		}
		Inner::process_message(message, origin, meter, id)
	}
}

impl pallet_message_queue::Config for Runtime {
	type RuntimeEvent = RuntimeEvent;
	#[cfg(feature = "runtime-benchmarks")]
	type MessageProcessor = pallet_message_queue::mock_helpers::NoopMessageProcessor<
		cumulus_primitives_core::AggregateMessageOrigin,
	>;
	#[cfg(not(feature = "runtime-benchmarks"))]
	type MessageProcessor = BoundedLengthProcessor<
		xcm_builder::ProcessXcmMessage<
			AggregateMessageOrigin,
			xcm_executor::XcmExecutor<XcmConfig>,
			RuntimeCall,
		>,
		MaxXcmMessageBytes,
	>;
	type Size = u32;
	type HeapSize = MessageQueueHeapSize;
	type MaxStale = MessageQueueMaxStale;
	// The XCMP queue pallet is only ever able to handle the `Sibling(ParaId)` origin:
	type QueueChangeHandler = NarrowOriginToSibling<XcmpQueue>;
	// NarrowOriginToSibling calls XcmpQueue's is_paused if Origin is sibling. Allows all other
	// origins. SafeModeXcmPause holds every queue while safe mode is on.
	type QueuePausedQuery = (NarrowOriginToSibling<XcmpQueue>, SafeModeXcmPause);
	type WeightInfo = ();
	type ServiceWeight = MessageQueueServiceWeight;

	type IdleMaxServiceWeight = MessageQueueServiceWeight;
}

/// Pauses every inbound XCM queue (relay, siblings, here) while safe mode is on. Messages stay
/// queued and are processed after safe mode ends.
pub struct SafeModeXcmPause;
impl frame_support::traits::QueuePausedQuery<AggregateMessageOrigin> for SafeModeXcmPause {
	fn is_paused(_origin: &AggregateMessageOrigin) -> bool {
		crate::SafeMode::is_entered()
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use frame_support::traits::fungible::{Balanced, Inspect};
	use parity_scale_codec::Encode;

	// The router quotes delivery to the relay chain in the relay chain token: the base fee plus a
	// fee per byte of the message.
	#[test]
	fn xcm_delivery_fee_to_the_relay_chain_is_quoted_in_the_relay_token() {
		ext_with_xcm_version().execute_with(|| {
			let msg = Xcm::<()>(vec![ClearOrigin]);
			let fee = ToParentBaseDeliveryFee::get() +
				msg.encoded_size() as u128 * ToParentByteFee::get();

			let (_, price) =
				<XcmRouter as SendXcm>::validate(&mut Some(Location::parent()), &mut Some(msg))
					.unwrap();

			// 3 ROC cents plus 2 bytes at 1 ROC millicent, in plancks.
			assert_eq!(fee, 100_066_665);
			assert_eq!(price, (Location::parent(), fee).into());
		});
	}

	// Root has no account to pay a delivery fee from, so its sends are not charged.
	#[test]
	fn xcm_delivery_fee_is_not_charged_to_root() {
		ext_with_xcm_version().execute_with(|| {
			let result = PolkadotXcm::send(
				RuntimeOrigin::root(),
				Box::new(xcm::VersionedLocation::from(Location::parent())),
				Box::new(xcm::VersionedXcm::from(Xcm(vec![ClearOrigin]))),
			);

			assert_eq!(result, Ok(()));
			assert_eq!(
				cumulus_pallet_parachain_system::PendingUpwardMessages::<Runtime>::get().len(),
				1
			);
		});
	}

	/// Without a known XCM version for the relay chain the router refuses every message.
	fn ext_with_xcm_version() -> sp_io::TestExternalities {
		let mut ext = sp_io::TestExternalities::default();
		ext.execute_with(|| {
			PolkadotXcm::force_default_xcm_version(
				RuntimeOrigin::root(),
				Some(xcm::latest::VERSION),
			)
			.unwrap();
		});
		ext
	}

	// 70/30 does not split this evenly, so the last sink takes a remainder.
	const FEE: Balance = 1_000_000_000_000_007;

	fn issuance() -> Balance {
		<Balances as Inspect<AccountId>>::total_issuance()
	}

	// Calls `BlockRewardWrapper` directly with a `Credit` like the one `UsingComponents` hands
	// over. The fee must reach the block-reward sinks in full without changing total issuance.
	#[test]
	fn block_reward_wrapper_pays_fee_to_sinks_without_changing_issuance() {
		sp_io::TestExternalities::default().execute_with(|| {
			frame_system::Pallet::<Runtime>::set_block_number(1);
			let sinks = <Runtime as pallet_block_reward::Config>::MigrationSinks::get();
			let sink_accounts: Vec<AccountId> = sinks
				.iter()
				.map(|sink| pallet_block_reward::Pallet::<Runtime>::resolve(&sink.target))
				.collect();
			pallet_block_reward::Sinks::<Runtime>::put(
				frame_support::BoundedVec::try_from(sinks).unwrap(),
			);
			let sinks_total = || {
				sink_accounts
					.iter()
					.map(<Balances as Inspect<AccountId>>::balance)
					.sum::<Balance>()
			};

			let credit = <Balances as Balanced<AccountId>>::issue(FEE);
			let (t1, sinks_before) = (issuance(), sinks_total());

			BlockRewardWrapper::on_unbalanced(credit);

			let (t2, sinks_after) = (issuance(), sinks_total());
			assert_eq!(
				t2,
				t1,
				"total issuance changed: T1={t1} T2={t2} fee={FEE} T2-T1={} sinks received={}",
				t2 as i128 - t1 as i128,
				sinks_after - sinks_before
			);
			assert_eq!(sinks_after - sinks_before, FEE, "the sinks together must receive the fee");
		});
	}

	// With no block-reward sinks BlockReward burns the fee. The wrapper must not burn it a second
	// time: total issuance falls by exactly the fee.
	#[test]
	fn block_reward_wrapper_burns_fee_once_when_there_are_no_sinks() {
		sp_io::TestExternalities::default().execute_with(|| {
			frame_system::Pallet::<Runtime>::set_block_number(1);
			assert!(pallet_block_reward::Sinks::<Runtime>::get().is_empty());

			// Issuance well above the fee, so a drop of 2 x fee would show instead of saturating.
			let holder: AccountId = [7u8; 32].into();
			let funds = <Balances as Balanced<AccountId>>::issue(10 * FEE);
			assert!(<Balances as Balanced<AccountId>>::resolve(&holder, funds).is_ok());
			let credit = <Balances as Balanced<AccountId>>::issue(FEE);
			let t1 = issuance();

			BlockRewardWrapper::on_unbalanced(credit);

			let t2 = issuance();
			assert_eq!(
				t1 - t2,
				FEE,
				"the fee must be burned once: T1={t1} T2={t2} fee={FEE} T2-T1={}",
				t2 as i128 - t1 as i128
			);
		});
	}

	// Raw sends are Root only: a signed account gets `BadOrigin` and nothing is queued.
	#[test]
	fn signed_xcm_send_is_rejected_with_bad_origin() {
		sp_io::TestExternalities::default().execute_with(|| {
			let origin = signed_alice_with_funds();

			let result = PolkadotXcm::send(
				origin,
				Box::new(xcm::VersionedLocation::from(Location::parent())),
				Box::new(xcm::VersionedXcm::from(Xcm(vec![ClearOrigin]))),
			);

			assert_eq!(result, Err(sp_runtime::DispatchError::BadOrigin));
			assert!(
				cumulus_pallet_parachain_system::PendingUpwardMessages::<Runtime>::get().is_empty()
			);
		});
	}

	// A signed origin for a funded account. The relay chain's XCM version is set, so the router
	// does not refuse a message for that reason.
	fn signed_alice_with_funds() -> RuntimeOrigin {
		PolkadotXcm::force_default_xcm_version(RuntimeOrigin::root(), Some(xcm::latest::VERSION))
			.unwrap();
		let alice: AccountId = [1u8; 32].into();
		<Balances as frame_support::traits::fungible::Mutate<AccountId>>::mint_into(
			&alice,
			1_000_000_000_000_000_000,
		)
		.unwrap();
		RuntimeOrigin::signed(alice)
	}

	// A signed origin cannot dispatch `transfer_assets_using_type_and_then`.
	#[test]
	fn signed_transfer_assets_using_type_and_then_is_filtered() {
		use sp_runtime::traits::Dispatchable;
		use xcm_executor::traits::TransferType;

		sp_io::TestExternalities::default().execute_with(|| {
			let origin = signed_alice_with_funds();
			let call =
				RuntimeCall::PolkadotXcm(pallet_xcm::Call::transfer_assets_using_type_and_then {
					dest: Box::new(xcm::VersionedLocation::from(Location::parent())),
					assets: Box::new(xcm::VersionedAssets::from(xcm::latest::Assets::from(vec![
						(Here, 1u128).into(),
					]))),
					assets_transfer_type: Box::new(TransferType::LocalReserve),
					remote_fees_id: Box::new(xcm::VersionedAssetId::from(AssetId(Here.into()))),
					fees_transfer_type: Box::new(TransferType::LocalReserve),
					custom_xcm_on_dest: Box::new(xcm::VersionedXcm::from(Xcm(vec![ClearOrigin]))),
					weight_limit: Unlimited,
				});

			let result = call.dispatch(origin);

			assert_eq!(
				result.map_err(|e| e.error),
				Err(frame_system::Error::<Runtime>::CallFiltered.into())
			);
			assert!(
				cumulus_pallet_parachain_system::PendingUpwardMessages::<Runtime>::get().is_empty()
			);
		});
	}

	// A signed origin cannot execute an XCM locally, as in peaq and krest.
	#[test]
	fn signed_xcm_execute_is_filtered() {
		sp_io::TestExternalities::default().execute_with(|| {
			let origin = signed_alice_with_funds();

			let result = PolkadotXcm::execute(
				origin,
				Box::new(xcm::VersionedXcm::from(Xcm(vec![ClearOrigin]))),
				Weight::from_parts(1_000_000_000, 64 * 1024),
			);

			assert_eq!(
				result.map_err(|e| e.error),
				Err(pallet_xcm::Error::<Runtime>::Filtered.into())
			);
		});
	}

	// The message queue drops a message longer than 8,192 bytes before it decodes anything.
	#[test]
	fn message_queue_refuses_a_message_over_8192_bytes() {
		use frame_support::traits::{ProcessMessage, ProcessMessageError};
		sp_io::TestExternalities::default().execute_with(|| {
			let process = |message: &[u8]| {
				let mut meter = sp_weights::WeightMeter::with_limit(Weight::MAX);
				<<Runtime as pallet_message_queue::Config>::MessageProcessor as ProcessMessage>::process_message(
					message,
					AggregateMessageOrigin::Parent,
					&mut meter,
					&mut [0u8; 32],
				)
			};
			assert_eq!(process(&[0xff; 8193]), Err(ProcessMessageError::Unsupported));
			assert_eq!(process(&[0xff; 8192]), Err(ProcessMessageError::Corrupt));
		});
	}

	// The weigher refuses a program whose `Transact` calls are together longer than 4,096 bytes,
	// nested programs included.
	#[test]
	fn weigher_refuses_transact_calls_over_4096_bytes() {
		use xcm_executor::traits::WeightBounds;
		let transact = |size: usize| -> Instruction<RuntimeCall> {
			let call = (0..size)
				.map(|n| RuntimeCall::System(frame_system::Call::remark { remark: vec![0; n] }))
				.find(|call| {
					let transact: Instruction<RuntimeCall> = Transact {
						origin_kind: OriginKind::SovereignAccount,
						fallback_max_weight: None,
						call: call.encode().into(),
					};
					transact_call_bytes(&[transact]) == size
				})
				.expect("some remark length hits the size");
			Transact {
				origin_kind: OriginKind::SovereignAccount,
				fallback_max_weight: None,
				call: call.encode().into(),
			}
		};
		sp_io::TestExternalities::default().execute_with(|| {
			let weigh = |message: Vec<Instruction<RuntimeCall>>| {
				<Weigher as WeightBounds<RuntimeCall>>::weight(&mut Xcm(message))
			};
			assert!(weigh(vec![transact(4096)]).is_ok());
			assert_eq!(weigh(vec![transact(4097)]), Err(()));
			assert_eq!(weigh(vec![transact(2049), transact(2049)]), Err(()));
			assert_eq!(weigh(vec![SetAppendix(Xcm(vec![transact(4097)]))]), Err(()));
		});
	}

	// Signed origins cannot call the ink! contracts module.
	#[test]
	fn contracts_calls_are_filtered() {
		use frame_support::traits::Contains;
		let call = RuntimeCall::Contracts(pallet_contracts::Call::upload_code {
			code: vec![],
			storage_deposit_limit: None,
			determinism: pallet_contracts::Determinism::Enforced,
		});
		assert!(!crate::BaseFilter::contains(&call));
	}
}
