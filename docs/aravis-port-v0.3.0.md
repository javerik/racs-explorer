# aravis-port v0.3.0 (tag commit 0288fa57, 2026-12-02)

### A.1 Public API (umbrella crate `aravis_port`)
- **Discovery:** `discover(timeout) -> Vec<DiscoveredDevice{manufacturer, model, serial, version, mac, current_ip, id}>`. For multiple NICs use `net::discover(&DiscoveryOptions{ bind_addrs: Vec<(Ipv4Addr, Option<broadcast>)>, timeout })`; the timeout applies per bind address.
- **Connect:** `Camera::new(&DiscoveredDevice)`, `connect(ip)`, `connect_addr(addr)`, `connect_addr_with_config(addr, DeviceConfig{transaction, heartbeat_period})`.
- **Features:**
  - `read::<T>/write::<T>` for T ∈ i64 / f64 / bool / String (enums as symbolic String);
  - `execute_command`, `is_available`, `is_locked`, `lock_depends_on`;
  - `feature_info(name) -> FeatureInfo{kind, available, locked, min, max, inc, unit, representation, entries: Option<Vec<EnumEntryState{name, value, available}>>}`;
  - `categories()`, `genicam_xml()`, `feature_kind()`, `read_chunk::<T>(&buffer, name)`, `has_control()`.
- **Device** (`camera.device()`): `read_register/write_register(u32)`, `read_memory/write_memory`, `stream_packet_size/set_…`, `do_not_fragment`, `fire_test_packet`. `Camera::test_packet_size` and `auto_packet_size(PacketSizeSearch)`.
- **Streaming:**
  - `start_stream(cb)`, `start_stream_with_config(StreamConfig, cb)`, `start_stream_channel[_with_config]() -> (StreamHandle, BufferPoolHandle)` (pool of 4 buffers of PayloadSize; `timeout_pop_buffer` / `push_buffer`);
  - `stop_stream(handle)` (executes AcquisitionStop); `StreamHandle::statistics() -> StreamStatistics`.
  - `open_stream` writes `GevSCPSPacketSize` from `cfg.packet_size`, then reads PayloadSize, then executes AcquisitionStart. It does **not** set TLParamsLocked; the app must do that.
- **Buffer:** `frame_id, status: BufferStatus{Success, Cleared, Timeout, MissingPackets, WrongPacketId, SizeMismatch, Filling, Aborted, PayloadNotSupported, Unknown}, payload_type: PayloadType{Image, …, Multipart, GenDcContainer…}, timestamp_ns, image: Option<ImageInfo{pixel_format, width, height, x_offset, y_offset}>, data()`.
- **`aravis_port::genicam::GenApiTree`** (public):
  - `parse`, `feature_names`, `category_children`, `node_kind`, `node_id`, `feature_info`;
  - `get_*/set_*` with any `RegisterAccess`; `register_range(io, id) -> (addr, len, dynamic)`; `command_spec`, `invalidate_cache`, `set_caching_enabled`, `register_description()`.
  - `RegisterAccess` trait: `read_memory(u64, len)`, `write_memory(u64, &[u8])`.
- **Lower level:** `core::gvcp` (header, messages, `Command` enum: Discovery, Bye, PacketResend, Read/WriteRegister, Read/WriteMemory, PendingAck), `core::bootstrap::offset` (VERSION … PERSISTENT_IP_0 0x064c, N_MESSAGE_CHANNELS 0x0900), `core::memory::ChunkTlvIndex`, `core::zip`.
- **GenICam node coverage:** Category, Integer, Float, Boolean, Enumeration, Command, String, StringReg, IntReg / MaskedIntReg, FloatReg, Register (as IntReg), Converter, IntConverter, SwissKnife, StructReg / StructEntry, pIsAvailable / pIsImplemented / pIsLocked.
- The fake camera (`aravis-port-fakecamera`) is described in the CHANGELOG 0.3.0 entry: `FakeCameraConfig{…, genicam_xml: Option<VendorXml>, gvcp_bind, …}`, `FrameSource`, Linescan3D mode, `set_unresponsive`, `set_scan3d_calibration`.

### A.2 Gaps found
1. No NIC enumeration.
2. No ForceIP command.
3. No GVCP event / message channel.
4. GenICam metadata (DisplayName, ToolTip, Description, Visibility, PollingTime, Streamable, ImposedAccessMode) is not exposed.
5. `Device::with_io` is `pub(crate)`, so there is no raw access to the tree.
6. Multipart leader: only the **first** part's ImageInfo is kept; part infos (offsets, sizes, purpose / region IDs) are not exposed. The data is placed by block offset into one flat buffer.
7. Only one stream channel.
8. No TLParamsLocked handling.
9. No GenApi persistence (feature bag) and no FileAccess helper.
10. No SO_RCVBUF tuning.

### A.3 App-side workarounds
1. `if-addrs` for NICs, then `net::discover` with one bind address per NIC (run concurrently).
2. Raw ForceIP: build a GVCP header with `core::gvcp` and send it as a UDP broadcast to port 3956 (payload layout: MAC hi/lo, IP, mask, gateway per GigE Vision spec).
3. Message channel: bind a UDP socket and write MCP / MCDA / MCTT / MCRC bootstrap registers via `write_register`. Parse EVENT_CMD (0x00C0) and EVENTDATA_CMD (0x00C2) and ack them.
4. Parse `genicam_xml()` with `quick-xml` for metadata.
5. Build an app-owned `GenApiTree::parse(camera.genicam_xml())` plus `RegisterAccess` over `Device::read_memory/write_memory`, using `read_register/write_register` for 4-byte accesses when the document schema is < 1.1 or the device is a C6 (mirror `aravis-port-device/src/io.rs::uses_legacy_register_access`). Invalidate the camera-side and app-side caches after writes.
6. Compute the part layout from the node map (see docs/camera-behaviour.md). Validate the summed sizes against PayloadSize and fall back to a single part on mismatch. Log a warning.
7. Not needed.
8. Write `TLParamsLocked=1` before and `0` after streaming in the app.
9. Implement both in `rx-camera` / `rx-io`.
10. Document a sysctl hint in the README.

