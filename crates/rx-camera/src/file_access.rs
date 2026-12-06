//! SFNC FileAccess protocol (what GenApi's `FileProtocolAdapter` does): download and upload of
//! camera files.
//!
//! One operation = `FileOperationSelector` (+ `FileAccessOffset` / `FileAccessLength` for
//! Read/Write), `FileOperationExecute`, then `FileOperationStatus` (must be `Success` when the
//! node exists) and `FileOperationResult` (bytes moved). Data goes through the `FileAccessBuffer`
//! register, at most its length per operation. The protocol is written against [`CameraIo`] so
//! it is unit-tested with an in-memory device ([`crate::camera_io::mock`]).
//!
//! The file is closed on every error after a successful open; a failed open is retried once after a
//! Close (a file left open by a crashed session); partial reads/writes continue at the returned
//! offset instead of failing.

use crate::camera_io::{Access, CameraIo};

pub const FILE_SELECTOR: &str = "FileSelector";
pub const FILE_OPERATION_SELECTOR: &str = "FileOperationSelector";
pub const FILE_OPERATION_EXECUTE: &str = "FileOperationExecute";
pub const FILE_OPEN_MODE: &str = "FileOpenMode";
pub const FILE_ACCESS_BUFFER: &str = "FileAccessBuffer";
pub const FILE_ACCESS_OFFSET: &str = "FileAccessOffset";
pub const FILE_ACCESS_LENGTH: &str = "FileAccessLength";
pub const FILE_OPERATION_STATUS: &str = "FileOperationStatus";
pub const FILE_OPERATION_RESULT: &str = "FileOperationResult";
pub const FILE_SIZE: &str = "FileSize";

/// FileSelector entry holding the camera's current settings as JSON (not every camera has it).
pub const USER_SET_CURRENT: &str = "UserSetCurrent";

/// Upper bound for a download without `FileSize` (guards against a device that never says EOF).
pub const MAX_FILE_SIZE: usize = 64 << 20;

/// `FileOpenMode` entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenMode {
    Read,
    Write,
    ReadWrite,
}

impl OpenMode {
    pub fn as_str(self) -> &'static str {
        match self {
            OpenMode::Read => "Read",
            OpenMode::Write => "Write",
            OpenMode::ReadWrite => "ReadWrite",
        }
    }
}

/// Whether files can be transferred: `FileSelector` and `FileAccessBuffer` exist and
/// `FileOperationExecute` is writable (WO or RW).
pub fn supported(io: &mut impl CameraIo) -> bool {
    io.meta().get(FILE_SELECTOR).is_some()
        && io.meta().get(FILE_ACCESS_BUFFER).is_some()
        && io.access(FILE_OPERATION_EXECUTE).writable()
}

/// FileSelector entries that are implemented and available (access ≠ NA/NI), document order.
/// Empty when FileSelector is not writable.
pub fn entries(io: &mut impl CameraIo) -> Vec<String> {
    if !io.access(FILE_SELECTOR).writable() {
        return Vec::new();
    }
    match io.info(FILE_SELECTOR).and_then(|i| i.entries) {
        Some(e) => e
            .into_iter()
            .filter(|e| e.available)
            .map(|e| e.name)
            .collect(),
        None => io
            .meta()
            .get(FILE_SELECTOR)
            .map(|n| n.entries.iter().map(|e| e.name.clone()).collect())
            .unwrap_or_default(),
    }
}

/// [`supported`] and `name` is one of the [`entries`].
pub fn has_entry(io: &mut impl CameraIo, name: &str) -> bool {
    supported(io) && entries(io).iter().any(|e| e == name)
}

/// Download a whole file. The size comes from `FileSize` after Open; without
/// that node it reads until the device returns less than requested.
pub fn download(io: &mut impl CameraIo, name: &str) -> Result<Vec<u8>, String> {
    let buf_len = prepare(io, name)?;
    open(io, name, OpenMode::Read)?;
    let r = read_all(io, buf_len);
    finish(io, name, r)
}

/// Upload (replace) a whole file: Open(Write), Write chunks, Close. An empty `data` truncates.
pub fn upload(io: &mut impl CameraIo, name: &str, data: &[u8]) -> Result<(), String> {
    let buf_len = prepare(io, name)?;
    open(io, name, OpenMode::Write)?;
    let r = write_all(io, buf_len, data);
    finish(io, name, r)
}

fn prepare(io: &mut impl CameraIo, name: &str) -> Result<usize, String> {
    if !supported(io) {
        return Err("the camera does not support FileAccess".into());
    }
    if !entries(io).iter().any(|e| e == name) {
        return Err(format!("{name} is not an available FileSelector entry"));
    }
    match io.register_len(FILE_ACCESS_BUFFER)? {
        0 => Err("FileAccessBuffer has length 0".into()),
        n => Ok(n),
    }
}

/// Close after a successful open, keeping the first error.
fn finish<T>(io: &mut impl CameraIo, name: &str, r: Result<T, String>) -> Result<T, String> {
    let closed = close(io);
    match (r, closed) {
        (Err(e), _) => Err(format!("{name}: {e}")),
        (Ok(_), Err(e)) => Err(format!("{name}: close: {e}")),
        (Ok(v), Ok(())) => Ok(v),
    }
}

/// Execute the selected operation and check `FileOperationStatus`.
fn run(io: &mut impl CameraIo, op: &str) -> Result<(), String> {
    io.execute(FILE_OPERATION_EXECUTE)?;
    if io.access(FILE_OPERATION_STATUS).readable() {
        let status = io.read_enum(FILE_OPERATION_STATUS)?;
        if status != "Success" {
            return Err(format!("{op} failed (FileOperationStatus {status})"));
        }
    }
    Ok(())
}

fn open(io: &mut impl CameraIo, name: &str, mode: OpenMode) -> Result<(), String> {
    match try_open(io, name, mode) {
        Ok(()) => Ok(()),
        // A file left open (e.g. by a crashed session) refuses a new Open: close, retry once.
        Err(first) => match close(io).and_then(|()| try_open(io, name, mode)) {
            Ok(()) => Ok(()),
            Err(_) => Err(format!("{name}: {first}")),
        },
    }
}

fn try_open(io: &mut impl CameraIo, name: &str, mode: OpenMode) -> Result<(), String> {
    io.write_enum(FILE_SELECTOR, name)?;
    io.write_enum(FILE_OPERATION_SELECTOR, "Open")?;
    if io.access(FILE_OPEN_MODE).writable() {
        io.write_enum(FILE_OPEN_MODE, mode.as_str())?;
    }
    run(io, "Open")
}

fn close(io: &mut impl CameraIo) -> Result<(), String> {
    io.write_enum(FILE_OPERATION_SELECTOR, "Close")?;
    run(io, "Close")
}

/// Select a Read/Write operation of `len` bytes at `offset` (selector first: offset and length
/// may be selected by FileOperationSelector).
fn select_transfer(
    io: &mut impl CameraIo,
    op: &str,
    offset: usize,
    len: usize,
) -> Result<(), String> {
    io.write_enum(FILE_OPERATION_SELECTOR, op)?;
    io.write_int(FILE_ACCESS_OFFSET, offset as i64)?;
    io.write_int(FILE_ACCESS_LENGTH, len as i64)
}

fn result(io: &mut impl CameraIo, op: &str, want: usize) -> Result<usize, String> {
    let n = io.read_int(FILE_OPERATION_RESULT)?;
    if n < 0 || n as usize > want {
        return Err(format!(
            "{op}: device reports {n} bytes for a {want}-byte request"
        ));
    }
    Ok(n as usize)
}

fn read_all(io: &mut impl CameraIo, buf_len: usize) -> Result<Vec<u8>, String> {
    let size = if io.access(FILE_SIZE).readable() {
        let n = io.read_int(FILE_SIZE)?;
        if !(0..=MAX_FILE_SIZE as i64).contains(&n) {
            return Err(format!("FileSize {n} out of range"));
        }
        Some(n as usize)
    } else {
        None
    };
    let mut out = Vec::with_capacity(size.unwrap_or(0));
    loop {
        let want = match size {
            Some(s) => (s - out.len()).min(buf_len),
            None => buf_len,
        };
        if want == 0 {
            break;
        }
        select_transfer(io, "Read", out.len(), want)?;
        run(io, "Read")?;
        let got = result(io, "Read", want)?;
        if got == 0 {
            if let Some(s) = size {
                return Err(format!(
                    "Read: device returned 0 bytes at {} of {s}",
                    out.len()
                ));
            }
            break;
        }
        out.extend(io.read_register(FILE_ACCESS_BUFFER, got)?);
        if size.is_none() {
            if got < want {
                break;
            }
            if out.len() > MAX_FILE_SIZE {
                return Err(format!("file exceeds {MAX_FILE_SIZE} bytes"));
            }
        }
    }
    Ok(out)
}

fn write_all(io: &mut impl CameraIo, buf_len: usize, data: &[u8]) -> Result<(), String> {
    let mut off = 0;
    while off < data.len() {
        let chunk = &data[off..data.len().min(off + buf_len)];
        select_transfer(io, "Write", off, chunk.len())?;
        // GVCP WRITEMEM needs a multiple of 4 bytes; FileAccessLength holds the real count.
        let mut padded = chunk.to_vec();
        let aligned = chunk.len().div_ceil(4) * 4;
        if aligned <= buf_len {
            padded.resize(aligned, 0);
        }
        io.write_register(FILE_ACCESS_BUFFER, &padded)?;
        run(io, "Write")?;
        let n = result(io, "Write", chunk.len())?;
        if n == 0 {
            return Err(format!(
                "Write: device accepted 0 bytes at {off} of {}",
                data.len()
            ));
        }
        off += n;
    }
    Ok(())
}

/// Access of the nodes [`supported`] looks at, for the log ("FileAccess: …").
pub fn describe_support(io: &mut impl CameraIo) -> String {
    [FILE_SELECTOR, FILE_ACCESS_BUFFER, FILE_OPERATION_EXECUTE]
        .map(|n| {
            let a: Access = io.access(n);
            format!("{n} {a:?}")
        })
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::camera_io::mock::{MockCam, BUFFER_LEN};

    fn data(n: usize) -> Vec<u8> {
        (0..n).map(|i| (i * 7 + 3) as u8).collect()
    }

    #[test]
    fn support_and_entries() {
        let mut cam = MockCam::new();
        assert!(supported(&mut cam));
        assert_eq!(
            entries(&mut cam),
            ["UserSetCurrent", "CalibrationFactory", "CalibrationUser"],
            "NA entry 'Hidden' left out"
        );
        assert!(has_entry(&mut cam, USER_SET_CURRENT));
        assert!(!has_entry(&mut cam, "Hidden"));

        let mut none = MockCam::without_file_access();
        assert!(!supported(&mut none));
        assert!(entries(&mut none).is_empty());
        assert!(download(&mut none, USER_SET_CURRENT).is_err());

        let mut na = MockCam::new();
        na.unavailable.insert(FILE_OPERATION_EXECUTE.into());
        assert!(!supported(&mut na), "FileOperationExecute NA");
    }

    #[test]
    fn upload_download_roundtrip_multi_chunk() {
        let mut cam = MockCam::new();
        let d = data(3 * BUFFER_LEN + 5);
        upload(&mut cam, "CalibrationUser", &d).unwrap();
        assert_eq!(cam.files["CalibrationUser"], d);
        assert_eq!(cam.unaligned_buffer_writes, 0, "buffer writes padded to 4");
        assert!(cam.open.is_none(), "closed");
        assert_eq!(cam.ops.first().unwrap(), "Open:CalibrationUser:Write");
        assert_eq!(cam.ops.last().unwrap(), "Close");
        assert_eq!(cam.ops.iter().filter(|o| o.starts_with("Write")).count(), 4);

        cam.ops.clear();
        let back = download(&mut cam, "CalibrationUser").unwrap();
        assert_eq!(back, d);
        assert_eq!(cam.ops.first().unwrap(), "Open:CalibrationUser:Read");
        assert_eq!(cam.ops.last().unwrap(), "Close");
        assert!(cam.open.is_none());
    }

    #[test]
    fn partial_transfers_continue() {
        let mut cam = MockCam::new();
        cam.max_chunk = 6;
        let d = data(40);
        upload(&mut cam, "UserSetCurrent", &d).unwrap();
        assert_eq!(cam.files["UserSetCurrent"], d);
        assert_eq!(download(&mut cam, "UserSetCurrent").unwrap(), d);
        assert!(cam.ops.contains(&"Read:6:16".to_owned()), "{:?}", cam.ops);
    }

    #[test]
    fn empty_file_and_truncate() {
        let mut cam = MockCam::new();
        cam.files.insert("CalibrationUser".into(), data(20));
        upload(&mut cam, "CalibrationUser", &[]).unwrap();
        assert!(cam.files["CalibrationUser"].is_empty());
        assert_eq!(
            download(&mut cam, "CalibrationUser").unwrap(),
            Vec::<u8>::new()
        );
    }

    #[test]
    fn status_error_closes_file() {
        let mut cam = MockCam::new();
        cam.files.insert("UserSetCurrent".into(), data(30));
        cam.fail_ops.insert("Read".into());
        let e = download(&mut cam, "UserSetCurrent").unwrap_err();
        assert!(e.contains("Read failed"), "{e}");
        assert_eq!(cam.ops.last().unwrap(), "Close");
        assert!(cam.open.is_none());

        cam.fail_ops = ["Write".to_owned()].into();
        cam.ops.clear();
        assert!(upload(&mut cam, "UserSetCurrent", &data(4)).is_err());
        assert_eq!(cam.ops.last().unwrap(), "Close");
        assert!(cam.open.is_none());
    }

    #[test]
    fn open_failure_and_stale_open() {
        let mut cam = MockCam::new();
        // File missing → Open(Read) fails; nothing left open.
        let e = download(&mut cam, "CalibrationFactory").unwrap_err();
        assert!(e.contains("Open failed"), "{e}");
        assert!(cam.open.is_none());

        // A file left open by someone else: Close, then Open again.
        cam.files.insert("CalibrationFactory".into(), data(8));
        cam.open = Some(("CalibrationUser".into(), "Write".into()));
        assert_eq!(download(&mut cam, "CalibrationFactory").unwrap(), data(8));
        assert!(cam.open.is_none());
    }

    #[test]
    fn unknown_entry_rejected_without_touching_device() {
        let mut cam = MockCam::new();
        assert!(download(&mut cam, "Nope").is_err());
        assert!(upload(&mut cam, "Hidden", b"x").is_err());
        assert!(cam.ops.is_empty());
    }

    #[test]
    fn describe() {
        let mut cam = MockCam::new();
        let s = describe_support(&mut cam);
        assert!(s.contains("FileOperationExecute WO"), "{s}");
    }
}
