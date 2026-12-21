//! Windows Hello (face, fingerprint or Windows PIN) before accounts and access settings can be
//! seen or changed, so someone at an unlocked PC can't quietly add a way in.

/// Ok(true) verified, Ok(false) cancelled or failed, Err(reason) when Hello isn't available.
#[cfg(windows)]
pub fn verify(hwnd: Option<isize>, message: &str) -> Result<bool, String> {
    use windows::core::{factory, HSTRING};
    use windows_future::IAsyncOperation;
    use windows::Security::Credentials::UI::{
        UserConsentVerificationResult, UserConsentVerifier, UserConsentVerifierAvailability,
    };
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::WinRT::IUserConsentVerifierInterop;

    let available = UserConsentVerifier::CheckAvailabilityAsync()
        .and_then(|op| op.join())
        .map_err(|e| format!("Windows Hello check failed: {e}"))?;
    if available != UserConsentVerifierAvailability::Available {
        return Err("Windows Hello isn't set up on this PC (Settings > Accounts > Sign-in options)".into());
    }
    let msg = HSTRING::from(message);
    let result = match hwnd {
        // Desktop apps must name their window, or the prompt opens behind it.
        Some(h) => {
            let interop = factory::<UserConsentVerifier, IUserConsentVerifierInterop>().map_err(|e| e.to_string())?;
            // SAFETY: `h` is this app's own live window handle.
            let op: IAsyncOperation<UserConsentVerificationResult> =
                unsafe { interop.RequestVerificationForWindowAsync(HWND(h as *mut _), &msg) }.map_err(|e| e.to_string())?;
            op.join()
        }
        None => UserConsentVerifier::RequestVerificationAsync(&msg).and_then(|op| op.join()),
    }
    .map_err(|e| format!("Windows Hello failed: {e}"))?;
    Ok(result == UserConsentVerificationResult::Verified)
}

#[cfg(not(windows))]
pub fn verify(_hwnd: Option<isize>, _message: &str) -> Result<bool, String> {
    Err("Windows Hello is only available on Windows".into())
}
