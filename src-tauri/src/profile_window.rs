//! Brings the window of an open profile forward (fork). Camoufox answers no
//! DevTools and Fury's port is for whoever automates it, so the system raises
//! their windows by process; Wayfern raises its own.

/// Raise the window of a running profile.
pub async fn show(profile_id: &str) -> Result<(), String> {
  let profile = crate::profile::ProfileManager::instance()
    .find_profile(profile_id)
    .map_err(|_| crate::backend_error("PROFILE_NOT_FOUND"))?;
  if !matches!(profile.browser.as_str(), "camoufox" | "fury") {
    return crate::mcp_server::McpServer::instance()
      .bring_profile_to_front(profile_id)
      .await;
  }
  let pid = profile
    .process_id
    .filter(|_| crate::browser_runner::browser_is_running_for(profile_id))
    .ok_or_else(|| crate::backend_error("PROFILE_NOT_RUNNING"))?;
  if !raise(pid) {
    // A browser started without windows, or one the system keeps behind.
    log::info!("Profile window not raised profile={profile_id} pid={pid}");
  }
  Ok(())
}

#[cfg(target_os = "macos")]
fn raise(pid: u32) -> bool {
  use objc2::{msg_send, rc::Retained, ClassType};
  use objc2_app_kit::{NSApplicationActivationOptions, NSRunningApplication};

  let Ok(pid) = i32::try_from(pid) else {
    return false;
  };
  // SAFETY: the class method takes a pid_t and returns an autoreleased
  // application or nil. The crate's own wrapper needs one more feature.
  let app: Option<Retained<NSRunningApplication>> = unsafe {
    msg_send![NSRunningApplication::class(), runningApplicationWithProcessIdentifier: pid]
  };
  app.is_some_and(|app| {
    app.unhide();
    app.activateWithOptions(NSApplicationActivationOptions::ActivateAllWindows)
  })
}

#[cfg(target_os = "windows")]
fn raise(pid: u32) -> bool {
  use windows::core::BOOL;
  use windows::Win32::Foundation::{HWND, LPARAM};
  use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindow, GetWindowThreadProcessId, IsIconic, IsWindowVisible,
    SetForegroundWindow, ShowWindow, GW_OWNER, SW_RESTORE,
  };

  struct Search {
    pid: u32,
    window: Option<HWND>,
  }

  /// Stops at the first visible main window of the process: the front one,
  /// since windows come in their order on the screen.
  unsafe extern "system" fn visit(window: HWND, search: LPARAM) -> BOOL {
    let search = &mut *(search.0 as *mut Search);
    let mut pid = 0;
    GetWindowThreadProcessId(window, Some(&mut pid));
    let is_main = IsWindowVisible(window).as_bool() && GetWindow(window, GW_OWNER).is_err();
    if pid == search.pid && is_main {
      search.window = Some(window);
      return BOOL(0);
    }
    BOOL(1)
  }

  let mut search = Search { pid, window: None };
  // SAFETY: `search` outlives the call, which runs `visit` on this thread.
  unsafe {
    // Stopping early is reported as an error too.
    let _ = EnumWindows(Some(visit), LPARAM(&mut search as *mut Search as isize));
    search.window.is_some_and(|window| {
      if IsIconic(window).as_bool() {
        let _ = ShowWindow(window, SW_RESTORE);
      }
      SetForegroundWindow(window).as_bool()
    })
  }
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn raise(_pid: u32) -> bool {
  false
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
  #[test]
  fn a_process_without_an_application_is_not_raised() {
    assert!(!super::raise(u32::MAX));
    // The test program itself has no windows.
    assert!(!super::raise(std::process::id()));
  }
}
