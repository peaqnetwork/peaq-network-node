# Safe mode and tx pause

## peaq-dev (spec_version 112)

- New pallets `SafeMode` (index 51) and `TxPause` (index 52), from polkadot-sdk
  `pallet-safe-mode` / `pallet-tx-pause`.
- New Root-only calls: `SafeMode.force_enter` (3 days, 43,200 blocks),
  `SafeMode.force_extend` (+1 day, 14,400 blocks), `SafeMode.force_exit`,
  `TxPause.pause`, `TxPause.unpause`. The deposit-based `SafeMode.enter` /
  `extend` return `NotConfigured`.
- While safe mode is on, only `System`, `Timestamp`, `ParachainSystem`,
  `Sudo`, `Multisig`, `SafeMode` and `TxPause` calls are accepted; every
  other call (including Ethereum / EVM transactions) is rejected by the
  transaction pool and fails with `CallFiltered` at dispatch. Root is not
  filtered.
- `TxPause` can pause single calls (for example the five EVM entry points);
  the same seven pallets cannot be paused.
- Inbound XCM is held in `MessageQueue` while safe mode is on and processed
  after it ends.
- Metadata: new events `SafeMode.*` and `TxPause.*`, new storage
  `SafeMode.EnteredUntil` / `SafeMode.Deposits` / `TxPause.PausedCalls`,
  new `RuntimeHoldReason::SafeMode` variant.
