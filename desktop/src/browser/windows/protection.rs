//! A fixed spelling alone cannot attest an executable. Reject installer
//! directories or files under non-system ownership or writable by an
//! unprivileged principal, including delete, rename and ACL replacement.
use super::*;
use std::{ffi::c_void, ptr::addr_of_mut};
use windows_sys::Win32::{
    Foundation::{GENERIC_ALL, GENERIC_WRITE, LocalFree},
    Security::{Authorization::*, *},
    Storage::FileSystem::{
        DELETE, FILE_APPEND_DATA, FILE_DELETE_CHILD, FILE_WRITE_ATTRIBUTES, FILE_WRITE_DATA,
        FILE_WRITE_EA, WRITE_DAC, WRITE_OWNER,
    },
};
struct Local(*mut c_void);
impl Drop for Local {
    fn drop(&mut self) {
        // SAFETY: this owner was initialized from a single LocalAlloc result.
        unsafe {
            LocalFree(self.0);
        }
    }
}

pub(super) fn protected(file: &File) -> io::Result<()> {
    const WRITE: u32 = GENERIC_WRITE
        | GENERIC_ALL
        | DELETE
        | WRITE_DAC
        | WRITE_OWNER
        | FILE_WRITE_ATTRIBUTES
        | FILE_WRITE_EA
        | FILE_DELETE_CHILD
        | FILE_WRITE_DATA
        | FILE_APPEND_DATA;
    let mut sd = null_mut();
    let mut owner = null_mut();
    let mut acl = null_mut();
    let mut installer = null_mut();
    let sid = windows_sys::w!("S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464");
    // SAFETY: the security descriptor and TrustedInstaller SID are kept
    // alive until all of their borrowed ACL, ACE and SID fields are checked.
    unsafe {
        if ConvertStringSidToSidW(sid, &mut installer) == 0 {
            return Err(refused());
        }
        let _installer = Local(installer);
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
            return Err(refused());
        }
        let _sd = Local(sd);
        let elevated = |sid: PSID| {
            !sid.is_null()
                && IsValidSid(sid) != 0
                && (IsWellKnownSid(sid, WinLocalSystemSid) != 0
                    || IsWellKnownSid(sid, WinBuiltinAdministratorsSid) != 0
                    || EqualSid(sid, installer) != 0)
        };
        if !elevated(owner) || acl.is_null() || IsValidAcl(acl) == 0 {
            return Err(refused());
        }
        for index in 0..(*acl).AceCount {
            let mut ptr = null_mut();
            if GetAce(acl, index.into(), &mut ptr) == 0 || ptr.is_null() {
                return Err(refused());
            }
            let header = &*ptr.cast::<ACE_HEADER>();
            if header.AceType == 1 || u32::from(header.AceFlags) & INHERIT_ONLY_ACE != 0 {
                continue;
            }
            if header.AceType != 0 || usize::from(header.AceSize) < size_of::<ACCESS_ALLOWED_ACE>()
            {
                return Err(refused());
            }
            let ace = ptr.cast::<ACCESS_ALLOWED_ACE>();
            if (*ace).Mask & WRITE != 0 && !elevated(addr_of_mut!((*ace).SidStart).cast()) {
                return Err(refused());
            }
        }
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn user_owned_program_directory_is_not_a_system_installation() {
    let dir = crate::store::private_test_dir();
    let file = File::create_new(dir.path().join("chrome.exe")).unwrap();
    assert!(protected(&file).is_err());
}
