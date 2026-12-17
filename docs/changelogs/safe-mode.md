# Safe mode and tx pause

## peaq-dev (spec_version 112)

- New pallets `SafeMode` (index 51) and `TxPause` (index 52), from polkadot-sdk
  `pallet-safe-mode` / `pallet-tx-pause`, and `SafeModePauseList` (index 53),
  a `pallet-membership` instance that holds the pause list.
- `SafeMode.force_enter`: Root enters for 24 hours (14,400 blocks); an account
  on the pause list enters for 2 hours (1,200 blocks). The pause list starts
  empty and only Root can change it. A list member has no other right: its
  `SafeModePauseList.change_key` is rejected by the call filter, and it pays
  the normal transaction fee for `force_enter`, so it needs a PEAQ balance.
- Root-only calls: `SafeMode.force_extend` (+24 hours, 14,400 blocks),
  `SafeMode.force_exit`, `TxPause.pause`, `TxPause.unpause`, and the
  `SafeModePauseList` calls. The deposit-based `SafeMode.enter` / `extend`
  return `NotConfigured`.
- While safe mode is on, only `System`, `Timestamp`, `ParachainSystem`,
  `Sudo`, `Multisig`, `SafeMode` and `TxPause` calls are accepted; every
  other call (including Ethereum / EVM transactions) is rejected by the
  transaction pool and fails with `CallFiltered` at dispatch. Root is not
  filtered.
- `TxPause` can pause single calls (for example the five EVM entry points);
  the same seven pallets cannot be paused.
- Inbound XCM is held in `MessageQueue` while safe mode is on and processed
  after it ends.
- Blocks whose digest carries a Frontier pre-runtime log (`PreLog`) are
  rejected when a node imports them and when relay validators check them.
  pallet-ethereum would otherwise run the Ethereum transactions in that log
  during `on_initialize`, outside the call filter, so safe mode and tx pause
  could not stop them. peaq collators never write this log.
- Metadata: new events `SafeMode.*`, `TxPause.*` and `SafeModePauseList.*`,
  new storage `SafeMode.EnteredUntil` / `SafeMode.Deposits` /
  `TxPause.PausedCalls` / `SafeModePauseList.Members` /
  `SafeModePauseList.Prime`, new `RuntimeHoldReason::SafeMode` variant.

## peaq (spec_version 116)

- Same change as peaq-dev above, applied to the peaq runtime: `SafeMode`
  (index 51), `TxPause` (index 52), `SafeModePauseList` (index 53), the same
  whitelist, durations, origins, pause list, XCM hold and PreLog rejection.
