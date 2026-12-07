# Camera behaviour

What the supported sensors (C5, C6 and older models) expect from their host, and the processing rules built on it.
Read the part for the area you change; the code named in each part is the reference for details.

## Connecting
- Multipart payloads need bit 0x40 in `GevSCCFG0` (0x0D24). Set it on connect when `GevSCC0` (0x0D20) has that bit.
- A lost connection shows as `has_control() == false`. There is no automatic reconnect.
- FileAccess is usable when `FileSelector` and `FileAccessBuffer` exist and `FileOperationExecute` can be written.
- Log events from the camera have the id 0x9300: a `u32` followed by UTF-8 text (`rx_camera::events`).
- `FileSelector` entries used by name: `UserSetCurrent` (settings as JSON), `CalibrationFactory` (read-only) and
  `CalibrationUser`.

## Acquisition (`rx_camera::worker`)
- Start: `ResetSequencerSensor` if present, `TLParamsLocked = 1`, `AcquisitionStart`.
  Stop: `AcquisitionStop`, `TLParamsLocked = 0`.
- A snapshot sets `AcquisitionMode = SingleFrame` and restores it, except on area-scan sensors whose `SensorReadoutMode`
  or `SensorSpeedMode` is not `Standard` (WARP, rolling shutter).
- The latest frame wins; there is no frame-rate limit. Missing rows of incomplete parts are filled with zeros.
- The display rate is bounded by the screen: a C7 at 98 FPS shows 60 fps on a 60 Hz monitor (GNOME/Wayland caps
  repaints at the refresh rate even with `AutoNoVsync`). The skipped frames are not lost; the stream bar shows
  "fps · screen 60 Hz" in that case (#52).

## Buffer layout (`rx_data::layout`, `rx_camera::layout_params`)
aravis-port does not expose part infos, so the layout comes from the node map and is checked against the payload size.

**Legacy cameras (no multipart).** DC0 = reflectance, DC1 = scatter, DC2 = range; disabled channels are left out. With
`NA` AOIs, `ND` enabled channels, AOI `a`, channel `d` and line pitch `LP`:
- part height `H / (NA · ND)`, row stride `LP · ND · NA`, offset `LP · (d + a · ND)`.
- `CameraMode = Image`: the AOIs are stacked. Each starts after the summed heights of the AOIs before it.
  `ImageModeAoiSelector` limits the image to one AOI.

**SFNC multipart.** One part per enabled component of every active region. Selectors are restored afterwards.
- Line scan uses the `RegionSelector` entries with `Scan3dExtraction` in their name, area scan those with `Region`.
  Area scan with `SensorMode = HighSpeed` has no multipart layout.
- `Scan3dMultiPeakMode` containing `SetFirst` gives one part per enabled peak.

**Anything else** is a single part.

**Region id** (16 bit, `rx_data::region_id`): bits 0–3 region, 4–7 extraction module (mask `0xF0`), 8–11 extraction
(0 none, 1 single peak, n ≥ 2 peak n−1), 12–15 sensor. Region values from 16 on use calibration slot value − 16 (4 slots).

**Purpose ids** beyond GenDC: 0x7 scatter, 42 token data (WARP), 0xFF00 integrated intensity, 0xFF01 curvature, 0xFF02 slope.

**Chunks:** walk back from the end of the buffer over `{u32 id, u32 length}` trailers (big endian) up to id 0xA5A5A5A5 or
0xA6A6A6A6.

## Pixels and measurements
- `Mono10p`, `Mono12p`, `Coord3D_C10p` and `Coord3D_C12p` are LSB-first bit streams. `Mono10Packed` and `Mono12Packed`
  have a different bit order: bytes 0 and 2 hold the high bits. Never decode one like the other (`rx_data::pixel`).
- Pixel units: `z = raw · scale + offset`, with scale `1 / 2^NumSubPixel`, or else `Scan3dCoordinateScale` / `Offset` of the
  extraction whose `Scan3dExtractionSource` is the region.
- Lines are directed from start to end; never normalise them. The longer axis steps one pixel at a time.
- Raw value 0 means "no measurement" in statistics without zeros, in the 3D view and in calibrated point exports.
- Line fit: least squares, drop residuals ≥ 5σ and refit, at most 10 times while under 10 % are outliers. The outlier share
  needs a floating-point division.

## Files (`rx_io`)
- `.bin` is the payload of the frame on screen, not of some buffer in the pool.
- `.stl`: two triangles per grid cell, each built from its own three pixels; triangles with a zero pixel are left out.
- `.xyz` without calibration holds the integers `x y raw`.
- `.cfg` is the `UserSetCurrent` file, or else a GenApi feature bag. A bag is applied twice between
  `DeviceRegistersStreamingStart` and `End`, because features depend on each other, and then read back
  (`rx_camera::config`).
- File transfers close the file on the camera after every error (`rx_camera::file_access`).

## Wizards (`app/src/wizard/`)
- They need the category `ImageWizard` or `ThreeDWizard` and an idle camera, and write through the nodes' `pAlias`.
- Cancel restores the values from before the wizard. Take the snapshot of a feature once: opening a page again must not
  replace it with values the wizard wrote.
- Older cameras name features differently: `ExposureTimeAbs`, `FramePeriode`, `NumCOGSP`. Save and write whichever exists.
- The 3D Wizard checks the trigger combination before it writes; IN1 for both triggers is not allowed.

## User interface
- A shortcut belongs to one action; Ctrl+G starts and stops the live image.
- The positional device argument works together with other options.
- All text is in English, exports and errors included.

## Calibration (M7, not implemented)
One calibration per region, at most four, from the camera files above or from disk (`.xml`, `.dat`, `.txt`). Mapping sensor
to world coordinates needs these values from the camera:
- `SensorWidth` and `SensorHeight`, and the scale and offset of the pixel units above.
- The region: `OffsetX`, `Width` and `Height`; the sizes are negative for `ReverseX` / `RegionReverseY`.
- Legacy cameras: `AoiOffsetY` and `AoiHeight` instead. With `AbsOffsetPos` use 0 and `SensorHeight`. `ReverseY` makes the
  height negative.
