//! Decode the current message and route all input through the same device/control path.
use super::*;

impl WindowState {
    pub(super) fn handle_input(&mut self, raw_handle: LPARAM, ticks: u64, delivery_code: usize) {
        if self.shutdown.load(Ordering::Acquire) {
            self.capture.stop();
            return;
        }
        // RAWINPUT is aligned for the header and mouse union, and no size-query allocation is used.
        let mut raw = RAWINPUT::default();
        let mut size = size_of::<RAWINPUT>() as u32;
        let read = unsafe {
            GetRawInputData(
                raw_handle as *mut c_void,
                RID_INPUT,
                (&mut raw as *mut RAWINPUT).cast(),
                &mut size,
                size_of::<RAWINPUTHEADER>() as u32,
            )
        };
        let header_size = size_of::<RAWINPUTHEADER>() as u32;
        if read == u32::MAX
            || read < header_size
            || read > size_of::<RAWINPUT>() as u32
            || raw.header.dwSize < header_size
            || raw.header.dwSize > read
        {
            // Identity is unavailable: mark incomplete without assigning an invented sequence.
            self.capture.fail();
            return;
        }
        self.route_raw(
            raw.header,
            if raw.header.dwType == RIM_TYPEMOUSE {
                if !payload_fits::<RAWMOUSE>(read, raw.header.dwSize) {
                    self.capture.failed_attempt(raw.header.hDevice as usize);
                    return;
                }
                buffer::Packet::Mouse(unsafe { raw.data.mouse })
            } else if raw.header.dwType == RIM_TYPEKEYBOARD {
                if !payload_fits::<RAWKEYBOARD>(read, raw.header.dwSize) {
                    self.capture
                        .shared
                        .input_dropped
                        .fetch_add(1, Ordering::Relaxed);
                    return;
                }
                buffer::Packet::Keyboard(unsafe { raw.data.keyboard })
            } else {
                buffer::Packet::Other
            },
            ticks,
            delivery_code,
        );
    }

    pub(super) fn route_raw(
        &mut self,
        header: RAWINPUTHEADER,
        packet: buffer::Packet,
        ticks: u64,
        delivery_code: usize,
    ) {
        if let buffer::Packet::Keyboard(keyboard) = packet {
            if keyboard.MakeCode != 255 {
                let mapped = if keyboard.MakeCode == 0 {
                    unsafe {
                        windows_sys::Win32::UI::Input::KeyboardAndMouse::MapVirtualKeyW(
                            keyboard.VKey as u32,
                            4,
                        )
                    }
                } else {
                    keyboard.MakeCode as u32
                };
                self.control_input(
                    ticks,
                    ControlInput::Keyboard {
                        virtual_key: keyboard.VKey,
                        scan_code: (mapped & 0xff) as u16,
                        extended: keyboard.Flags & 0x6 != 0 || mapped & 0xff00 != 0,
                        down: keyboard.Flags & 0x1 == 0,
                    },
                );
            }
            return;
        }
        let buffer::Packet::Mouse(mouse) = packet else {
            return;
        };
        let handle = header.hDevice as usize;
        let buttons = unsafe { mouse.Anonymous.Anonymous };
        if self.capture.shared.delivery.enabled.load(Ordering::Relaxed) {
            let selected = self.capture.handles.get(&handle).is_some_and(|&index| {
                let device = &self.capture.device_states[index];
                self.capture
                    .counts
                    .selected()
                    .map_or(device.selected, |key| key == device.key)
                    && device.present
            });
            self.capture.shared.delivery.record(delivery_code, selected);
        }
        self.capture.capture_mouse(handle, mouse, ticks);
        if buttons.usButtonFlags != 0 {
            self.control_input(
                ticks,
                ControlInput::Mouse {
                    flags: buttons.usButtonFlags,
                    data: buttons.usButtonData,
                },
            );
        }
    }
}

fn payload_fits<T>(read: u32, declared: u32) -> bool {
    let required = (std::mem::offset_of!(RAWINPUT, data) + size_of::<T>()) as u32;
    read >= required && declared >= required
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn current_message_requires_both_returned_and_declared_payload_lengths() {
        let full = size_of::<RAWINPUT>() as u32;
        let header = size_of::<RAWINPUTHEADER>() as u32;
        assert!(!payload_fits::<RAWMOUSE>(full, header));
        assert!(!payload_fits::<RAWKEYBOARD>(full, header));
        assert!(!payload_fits::<RAWMOUSE>(header, full));
        assert!(!payload_fits::<RAWKEYBOARD>(header, full));
        assert!(payload_fits::<RAWMOUSE>(full, full));
        assert!(payload_fits::<RAWKEYBOARD>(full, full));
    }
}
