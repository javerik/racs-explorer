# ADR 0004 — GenDC in pure Rust, TokenDecoderLib via runtime FFI

Status: accepted (2026-12-02, confirmed by the user)

The GenDC container is an EMVA spec, so it is implemented in rx-io and verified against sample .gendc files. TokenDecoderLib is a proprietary C library; rx-token loads it at runtime with libloading and stays optional.
