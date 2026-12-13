//! Create a protected ACL at creation, never by tightening an existing
//! directory afterwards. A filesystem that ignored the ACL fails verification.
use super::super::{Result, WRITE};
use std::{
    ffi::c_void,
    fs::File,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr::{addr_of_mut, null_mut},
};
use windows_sys::Win32::{
    Foundation::LocalFree,
    Security::{Authorization::*, *},
    System::Threading::{GetCurrentProcess, OpenProcessToken},
};

struct Local(*mut c_void);
impl Drop for Local {
    fn drop(&mut self) {
        // SAFETY: the Win32 calls below allocate each owned result with LocalAlloc.
        unsafe { LocalFree(self.0) };
    }
}

fn current<T>(use_sid: impl FnOnce(PSID) -> Result<T>) -> Result<T> {
    let mut raw = null_mut();
    // SAFETY: the process pseudo-handle is valid. A successful token handle
    // is closed exactly once. Aligned storage covers the user structure + SID.
    unsafe {
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw) == 0 {
            return Err(WRITE.into());
        }
        let token = OwnedHandle::from_raw_handle(raw);
        let mut data = [0usize; 128];
        let mut used = 0;
        if GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            data.as_mut_ptr().cast(),
            size_of_val(&data) as u32,
            &mut used,
        ) == 0
            || used < size_of::<TOKEN_USER>() as u32
        {
            return Err(WRITE.into());
        }
        let user = (*data.as_ptr().cast::<TOKEN_USER>()).User.Sid;
        if IsValidSid(user) == 0 {
            return Err(WRITE.into());
        }
        use_sid(user)
    }
}

pub(in crate::store::migrate) fn create<T>(
    directory: bool,
    action: impl FnOnce(&SECURITY_ATTRIBUTES) -> T,
) -> Result<T> {
    current(|user| {
        // SAFETY: user belongs to the current token buffer. Both converted
        // strings and the descriptor outlive their consumers.
        unsafe {
            let mut sid = null_mut();
            if ConvertSidToStringSidW(user, &mut sid) == 0 {
                return Err(WRITE.into());
            }
            let _sid = Local(sid.cast());
            let mut len = 0;
            while *sid.add(len) != 0 {
                len += 1;
            }
            let sid =
                String::from_utf16(std::slice::from_raw_parts(sid, len)).map_err(|_| WRITE)?;
            let inherit = if directory { "OICI" } else { "" };
            let sddl = format!("O:{sid}D:P(A;{inherit};FA;;;{sid})(A;{inherit};FA;;;SY)\0");
            let wide: Vec<_> = sddl.encode_utf16().collect();
            let mut sd = null_mut();
            if ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide.as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                null_mut(),
            ) == 0
            {
                return Err(WRITE.into());
            }
            let _sd = Local(sd);
            Ok(action(&SECURITY_ATTRIBUTES {
                nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: sd,
                bInheritHandle: 0,
            }))
        }
    })
}

pub(crate) fn private(file: &File) -> Result<()> {
    current(|user| {
        let mut sd = null_mut();
        let mut acl = null_mut();
        let mut owner = null_mut();
        // SAFETY: security APIs return pointers into the live LocalAlloc
        // descriptor. Accept only ordinary allow ACEs for this user or SYSTEM.
        unsafe {
            if GetSecurityInfo(
                file.as_raw_handle(),
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                &mut owner,
                null_mut(),
                &mut acl,
                null_mut(),
                &mut sd,
            ) != 0
            {
                return Err(WRITE.into());
            }
            let _sd = Local(sd);
            if owner.is_null()
                || EqualSid(owner, user) == 0
                || acl.is_null()
                || IsValidAcl(acl) == 0
                || (*acl).AceCount == 0
            {
                return Err(WRITE.into());
            }
            let mut allowed = false;
            for i in 0..(*acl).AceCount {
                let mut ace = null_mut();
                if GetAce(acl, i.into(), &mut ace) == 0 || ace.is_null() {
                    return Err(WRITE.into());
                }
                let header = &*ace.cast::<ACE_HEADER>();
                if header.AceType != 0
                    || usize::from(header.AceSize) < size_of::<ACCESS_ALLOWED_ACE>()
                {
                    return Err(WRITE.into());
                }
                let sid = addr_of_mut!((*ace.cast::<ACCESS_ALLOWED_ACE>()).SidStart).cast();
                if EqualSid(sid, user) != 0 {
                    allowed = true;
                } else if IsWellKnownSid(sid, WinLocalSystemSid) == 0 {
                    return Err(WRITE.into());
                }
            }
            if allowed { Ok(()) } else { Err(WRITE.into()) }
        }
    })
}
