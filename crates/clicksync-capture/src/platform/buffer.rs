//! Reusable aligned Raw Input buffer. Parsing does not pump messages or own capture state.
use std::{io, mem::size_of, slice};
use windows_sys::Win32::UI::Input::{
    GetRawInputBuffer, RAWINPUT, RAWINPUTHEADER, RAWKEYBOARD, RAWMOUSE, RIM_TYPEKEYBOARD,
    RIM_TYPEMOUSE,
};

pub(super) struct Buffer {
    words: Vec<usize>,
}

impl Buffer {
    pub fn new() -> Self {
        Self {
            words: vec![0; 8192],
        }
    }
    pub fn read(&mut self) -> io::Result<usize> {
        let mut bytes = (self.words.len() * size_of::<usize>()) as u32;
        let count = unsafe {
            GetRawInputBuffer(
                self.words.as_mut_ptr().cast(),
                &mut bytes,
                size_of::<RAWINPUTHEADER>() as u32,
            )
        };
        if count == u32::MAX {
            Err(io::Error::last_os_error())
        } else {
            Ok(count as usize)
        }
    }
    pub fn visit(
        &self,
        count: usize,
        visitor: impl FnMut(RAWINPUTHEADER, Packet),
    ) -> io::Result<()> {
        let bytes = unsafe {
            slice::from_raw_parts(
                self.words.as_ptr().cast::<u8>(),
                self.words.len() * size_of::<usize>(),
            )
        };
        visit(bytes, count, visitor)
    }
}

pub(super) enum Packet {
    Mouse(RAWMOUSE),
    Keyboard(RAWKEYBOARD),
    Other,
}

pub(super) fn visit(
    bytes: &[u8],
    count: usize,
    mut visitor: impl FnMut(RAWINPUTHEADER, Packet),
) -> io::Result<()> {
    let invalid = || {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "malformed buffered Raw Input record",
        )
    };
    let header_size = size_of::<RAWINPUTHEADER>();
    let data_offset = std::mem::offset_of!(RAWINPUT, data);
    let mut offset = 0usize;
    for _ in 0..count {
        if bytes.len().saturating_sub(offset) < header_size {
            return Err(invalid());
        }
        let header = unsafe {
            bytes
                .as_ptr()
                .add(offset)
                .cast::<RAWINPUTHEADER>()
                .read_unaligned()
        };
        let size = header.dwSize as usize;
        if size < header_size || size > bytes.len() - offset {
            return Err(invalid());
        }
        let packet = match header.dwType {
            RIM_TYPEMOUSE if size >= data_offset + size_of::<RAWMOUSE>() => Packet::Mouse(unsafe {
                bytes
                    .as_ptr()
                    .add(offset + data_offset)
                    .cast::<RAWMOUSE>()
                    .read_unaligned()
            }),
            RIM_TYPEKEYBOARD if size >= data_offset + size_of::<RAWKEYBOARD>() => {
                Packet::Keyboard(unsafe {
                    bytes
                        .as_ptr()
                        .add(offset + data_offset)
                        .cast::<RAWKEYBOARD>()
                        .read_unaligned()
                })
            }
            RIM_TYPEMOUSE | RIM_TYPEKEYBOARD => return Err(invalid()),
            _ => Packet::Other,
        };
        visitor(header, packet);
        offset += size.next_multiple_of(size_of::<usize>());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn bytes(raw: &[RAWINPUT]) -> &[u8] {
        unsafe { slice::from_raw_parts(raw.as_ptr().cast(), std::mem::size_of_val(raw)) }
    }
    #[test]
    fn buffered_records_keep_device_identity_type_and_order() {
        let mut packets = [RAWINPUT::default(); 3];
        for (i, p) in packets.iter_mut().enumerate() {
            p.header.dwSize = size_of::<RAWINPUT>() as u32;
            p.header.hDevice = (i + 1) as _;
        }
        packets[1].header.dwType = RIM_TYPEKEYBOARD;
        let mut seen = Vec::new();
        visit(bytes(&packets), 3, |h, p| {
            seen.push((h.hDevice as usize, matches!(p, Packet::Keyboard(_))))
        })
        .unwrap();
        assert_eq!(seen, [(1, false), (2, true), (3, false)]);
    }
    #[test]
    fn buffered_invalid_lengths_are_rejected_before_reading_payload() {
        let mut raw = RAWINPUT::default();
        raw.header.dwSize = 1;
        assert!(visit(bytes(&[raw]), 1, |_, _| panic!("invalid payload")).is_err());
        raw.header.dwSize = size_of::<RAWINPUT>() as u32;
        assert!(
            visit(
                &bytes(&[raw])[..size_of::<RAWINPUTHEADER>()],
                1,
                |_, _| panic!("truncated payload")
            )
            .is_err()
        );
    }
}
