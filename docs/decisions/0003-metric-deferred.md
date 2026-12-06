# ADR 0003 — Metric (mm) features deferred to M7

Status: accepted (2026-12-02, confirmed by the user)

Pixel-to-world conversion for the supported cameras needs a closed calibration library. Pixel/PixelNorming units ship first; a Calibration trait in rx-metric leaves room for loading that library at runtime later.
