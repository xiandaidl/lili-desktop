//! Passive left-click recognition for a live office layer only.
//! Feed WM_INPUT before normal DispatchMessageW (needed for raw input cleanup).
//! The hit callback receives physical layer client pixels. Drop before layer teardown.
use super::*;
use std::mem::size_of;
use windows::Win32::{
    Graphics::Gdi::ScreenToClient,
    UI::{
        Accessibility::{AccessibleObjectFromPoint, WindowFromAccessibleObject, ROLE_SYSTEM_LIST},
        Input::{
            KeyboardAndMouse::{
                GetKeyState, VK_CONTROL, VK_MBUTTON, VK_MENU, VK_RBUTTON, VK_SHIFT,
            },
            *,
        },
    },
};

const DEVICE_SIZE: u32 = size_of::<RAWINPUTDEVICE>() as u32;
const MAX_PRESS_MS: u32 = 600;
fn mouse(target: HWND, flags: RAWINPUTDEVICE_FLAGS) -> RAWINPUTDEVICE {
    RAWINPUTDEVICE {
        usUsagePage: 1,
        usUsage: 2,
        dwFlags: flags,
        hwndTarget: target,
    }
}

// A raw device registration is process-wide. Never replace another component's sink.
unsafe fn registered() -> Result<Option<RAWINPUTDEVICE>> {
    let mut devices = [RAWINPUTDEVICE::default(); 32];
    let mut count = devices.len() as u32;
    let n = GetRegisteredRawInputDevices(Some(devices.as_mut_ptr()), &mut count, DEVICE_SIZE);
    if n as usize > devices.len() {
        return Err(Error::from_win32());
    }
    Ok(devices[..n as usize]
        .iter()
        .copied()
        .find(|d| d.usUsagePage == 1 && (d.usUsage == 2 || d.usUsage == 0)))
}

#[derive(Clone, Copy)]
struct Press {
    start: POINT,
    time: u32,
    id: usize,
    device: HANDLE,
    list: HWND,
}
impl Press {
    fn same_target(self, id: usize, list: HWND) -> bool {
        self.id == id && self.list == list
    }
    fn valid(self, pt: POINT, time: u32, limit: (u32, u32)) -> bool {
        time.wrapping_sub(self.time) <= MAX_PRESS_MS
            && self.start.x.abs_diff(pt.x) < limit.0
            && self.start.y.abs_diff(pt.y) < limit.1
    }
}

fn background(child: i32, role: i32) -> bool {
    child == 0 && role == ROLE_SYSTEM_LIST as i32
}

// Ask MSAA only about the role at the point. Never enumerate items or access names.
unsafe fn blank(list: HWND, pt: POINT) -> Option<()> {
    if WindowFromPoint(pt) != list {
        return None;
    }
    let mut object = None;
    let mut child = VARIANT::default();
    AccessibleObjectFromPoint(pt, &mut object, &mut child).ok()?;
    let object = object?;
    let mut owner = HWND::default();
    WindowFromAccessibleObject(&object, Some(&mut owner)).ok()?;
    if owner != list || child != VARIANT::from(0i32) {
        return None;
    }
    let role = object.get_accRole(&child).ok()?;
    background(i32::try_from(&child).ok()?, i32::try_from(&role).ok()?).then_some(())
}

unsafe fn desktop_list(host: Host) -> Result<HWND> {
    let list = FindWindowExW(host.icons, None, w!("SysListView32"), None)?;
    if pid(list) != pid(host.root) || !IsWindowVisible(list).as_bool() {
        return Err(unsupported());
    }
    Ok(list)
}

pub struct OfficeInput {
    target: HWND,
    surface: HWND,
    host: Host,
    drag: (u32, u32),
    press: Option<Press>,
}
impl OfficeInput {
    pub unsafe fn enable(controller: HWND, layer: &Layer) -> Result<Self> {
        if layer.should_stop(false)
            || pid(controller) != std::process::id()
            || registered()?.is_some()
        {
            return Err(unsupported());
        }
        desktop_list(layer.host)?;
        RegisterRawInputDevices(&[mouse(controller, RIDEV_INPUTSINK)], DEVICE_SIZE)?;
        Ok(Self {
            target: controller,
            surface: layer.hwnd,
            host: layer.host,
            drag: (
                GetSystemMetrics(SM_CXDRAG).max(1) as u32,
                GetSystemMetrics(SM_CYDRAG).max(1) as u32,
            ),
            press: None,
        })
    }
    pub fn client_size(&self) -> (u32, u32) {
        (self.host.area.right as u32, self.host.area.bottom as u32)
    }
    pub fn cancel(&mut self) {
        self.press = None;
    }

    /// Returns (object id, client x, client y) once on release. Dispatch WM_INPUT
    /// normally afterwards, even on a miss. Cancel on lock, hiding or suspension.
    pub unsafe fn click(
        &mut self,
        msg: &MSG,
        hit: impl FnOnce(i32, i32) -> Option<usize>,
    ) -> Option<(usize, i32, i32)> {
        if msg.hwnd != self.target || msg.message != WM_INPUT {
            return None;
        }
        let mut packet = RAWINPUT::default();
        let mut size = size_of::<RAWINPUT>() as u32;
        let n = GetRawInputData(
            HRAWINPUT(msg.lParam.0 as *mut _),
            RID_INPUT,
            Some((&mut packet as *mut RAWINPUT).cast()),
            &mut size,
            size_of::<RAWINPUTHEADER>() as u32,
        );
        if n == u32::MAX
            || n < (size_of::<RAWINPUTHEADER>() + size_of::<RAWMOUSE>()) as u32
            || packet.header.dwType != RIM_TYPEMOUSE.0
        {
            self.cancel();
            return None;
        }
        let flags = packet.data.mouse.Anonymous.Anonymous.usButtonFlags as u32;
        if flags == 0 {
            if self
                .press
                .is_some_and(|p| !p.valid(msg.pt, msg.time, self.drag))
            {
                self.cancel();
            }
            return None;
        }
        let prior = self.press.take();
        let down = flags == RI_MOUSE_LEFT_BUTTON_DOWN;
        if !down && flags != RI_MOUSE_LEFT_BUTTON_UP {
            return None;
        }
        let device = packet.header.hDevice;
        if !down {
            let p = prior?;
            if p.device != device || !p.valid(msg.pt, msg.time, self.drag) {
                return None;
            }
        }
        let mut pt = msg.pt;
        if !ScreenToClient(self.surface, &mut pt).as_bool()
            || pt.x < 0
            || pt.y < 0
            || pt.x >= self.host.area.right
            || pt.y >= self.host.area.bottom
        {
            return None;
        }
        let id = hit(pt.x, pt.y)?;
        if [VK_CONTROL, VK_SHIFT, VK_MENU, VK_RBUTTON, VK_MBUTTON]
            .iter()
            .any(|k| GetKeyState(k.0 as i32) < 0)
            || !IsWindowVisible(self.surface).as_bool()
            || GetParent(self.surface).ok() != Some(self.host.root)
            || GetShellWindow() != self.host.root
            || GetWindow(self.surface, GW_HWNDPREV).ok() != Some(self.host.icons)
            || client(self.surface).ok() != Some(self.host.area)
        {
            return None;
        }
        // Explorer can replace its list without replacing the parent view.
        // Resolve it only over a hotspot, never on motion or a timer.
        let list = desktop_list(self.host).ok()?;
        if !down && !prior?.same_target(id, list) {
            return None;
        }
        blank(list, msg.pt)?;
        if down {
            self.press = Some(Press {
                start: msg.pt,
                time: msg.time,
                id,
                device,
                list,
            });
            None
        } else {
            Some((id, pt.x, pt.y))
        }
    }
}
impl Drop for OfficeInput {
    fn drop(&mut self) {
        unsafe {
            if registered().ok().flatten() == Some(mouse(self.target, RIDEV_INPUTSINK)) {
                let _ =
                    RegisterRawInputDevices(&[mouse(HWND::default(), RIDEV_REMOVE)], DEVICE_SIZE);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_list_self_is_empty() {
        assert!(background(0, 33));
        assert!(!background(1, 33));
        assert!(!background(0, 34));
        assert!(!background(0, 0));
    }
    #[test]
    fn drag_timeout_and_clock_wrap() {
        let p = Press {
            start: POINT { x: 200, y: 100 },
            time: u32::MAX - 20,
            id: 1,
            device: HANDLE::default(),
            list: HWND(1usize as *mut _),
        };
        assert!(p.same_target(1, p.list));
        assert!(!p.same_target(1, HWND(2usize as *mut _)));
        assert!(!p.same_target(2, p.list));
        assert!(p.valid(POINT { x: 202, y: 99 }, 40, (4, 4)));
        assert!(!p.valid(POINT { x: 196, y: 100 }, 40, (4, 4)));
        assert!(!p.valid(POINT { x: 200, y: 106 }, 40, (4, 4)));
        assert!(!p.valid(p.start, 600, (4, 4)));
    }
}
