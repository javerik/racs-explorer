# ADR 0002 — aravis-port pinned at v0.3.0, gaps worked around in-app

Status: accepted (2026-12-02, confirmed by the user)

The user asked for aravis-port v0.3.0. Missing features (NIC enumeration, ForceIP, message channel/events, GenICam metadata, raw tree access, multipart part infos) are implemented in rx-camera on top of the public API. See docs/aravis-port-v0.3.0.md A.2/A.3.
