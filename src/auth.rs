//! Asks PAM whether a password is right.

use std::{
    ffi::{CStr, CString, c_char, c_int, c_void},
    io,
    path::Path,
    ptr,
    sync::mpsc::{self, Sender},
    thread,
};

use zeroize::Zeroizing;

/// The rules for Rillway, if the administrator wrote some.
const OWN_SERVICE: &CStr = c"rillway";
/// Exists on all distributions and checks the password like the login on a terminal does.
const DEFAULT_SERVICE: &CStr = c"login";

/// The parts of `security/pam_appl.h` that are needed.
mod pam {
    use super::{c_char, c_int, c_void};

    pub(super) const SUCCESS: c_int = 0;
    pub(super) const BUFFER_ERROR: c_int = 5;
    pub(super) const WRONG_PASSWORD: c_int = 7;
    pub(super) const CONVERSATION_ERROR: c_int = 19;
    pub(super) const REFRESH_CREDENTIALS: c_int = 0x10;
    pub(super) const ASK_HIDDEN: c_int = 1;
    pub(super) const SHOW_ERROR: c_int = 3;
    pub(super) const SHOW_TEXT: c_int = 4;
    pub(super) const MAX_MESSAGES: usize = 32;

    #[repr(C)]
    pub(super) struct Handle {
        _private: [u8; 0],
    }

    #[repr(C)]
    pub(super) struct Message {
        pub(super) style: c_int,
        pub(super) text: *const c_char,
    }

    #[repr(C)]
    pub(super) struct Response {
        pub(super) text: *mut c_char,
        pub(super) code: c_int,
    }

    #[repr(C)]
    pub(super) struct Conversation {
        pub(super) function:
            extern "C" fn(c_int, *mut *const Message, *mut *mut Response, *mut c_void) -> c_int,
        pub(super) data: *mut c_void,
    }

    #[link(name = "pam")]
    unsafe extern "C" {
        /// Uses the directories of the system if `directory` is null.
        pub(super) fn pam_start_confdir(
            service: *const c_char,
            user: *const c_char,
            conversation: *const Conversation,
            directory: *const c_char,
            handle: *mut *mut Handle,
        ) -> c_int;
        pub(super) fn pam_authenticate(handle: *mut Handle, flags: c_int) -> c_int;
        pub(super) fn pam_setcred(handle: *mut Handle, flags: c_int) -> c_int;
        pub(super) fn pam_end(handle: *mut Handle, status: c_int) -> c_int;
        pub(super) fn pam_strerror(handle: *mut Handle, error: c_int) -> *const c_char;
    }
}

/// The user that Rillway runs as.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct User {
    pub(crate) name: String,
    /// Empty if it is not set.
    pub(crate) full_name: String,
}

impl User {
    pub(crate) fn shown_name(&self) -> &str {
        match self.full_name.is_empty() {
            true => &self.name,
            false => &self.full_name,
        }
    }

    /// Stands in for a missing picture.
    pub(crate) fn initial(&self) -> String {
        let first = self.shown_name().chars().take(1);
        first.flat_map(char::to_uppercase).collect()
    }

    /// Asks the system instead of the environment, because this decides whose password counts.
    pub(crate) fn current() -> io::Result<Self> {
        let mut buffer = vec![0; 16 * 1024];
        // SAFETY: All fields are integers or pointers, for which zeros are valid.
        let mut entry: libc::passwd = unsafe { std::mem::zeroed() };
        let mut found = ptr::null_mut();
        // SAFETY: All pointers are valid during the call, and the length is the buffer's.
        let error = unsafe {
            libc::getpwuid_r(
                libc::getuid(),
                &mut entry,
                buffer.as_mut_ptr(),
                buffer.len(),
                &mut found,
            )
        };
        if error != 0 {
            return Err(io::Error::from_raw_os_error(error));
        }
        if found.is_null() {
            return Err(io::Error::other("the current user has no account"));
        }
        // SAFETY: The strings are in the buffer, which still exists, and end with a zero.
        let text = |text: *const c_char| match text.is_null() {
            true => String::new(),
            false => unsafe { CStr::from_ptr(text) }
                .to_string_lossy()
                .into_owned(),
        };
        // Office and phone number can follow the name.
        let full_name = text(entry.pw_gecos);
        Ok(Self {
            name: text(entry.pw_name),
            full_name: full_name
                .split(',')
                .next()
                .unwrap_or_default()
                .trim()
                .into(),
        })
    }
}

pub(crate) type Password = Zeroizing<String>;
/// Contains what to tell the user if the password was not accepted.
pub(crate) type Verdict = Result<(), String>;

/// Checks passwords on another thread, because PAM waits for some time after a wrong one.
pub(crate) fn start(
    user: &User,
    publish: impl Fn(Verdict) -> bool + Send + 'static,
) -> io::Result<Sender<Password>> {
    let user = CString::new(user.name.as_str())?;
    let (sender, passwords) = mpsc::channel::<Password>();
    thread::Builder::new()
        .name("password".into())
        .spawn(move || {
            for password in passwords {
                if !publish(check(service(), None, &user, &password)) {
                    return;
                }
            }
        })?;
    Ok(sender)
}

fn service() -> &'static CStr {
    let exists = |directory: &str| {
        OWN_SERVICE
            .to_str()
            .is_ok_and(|name| Path::new(directory).join(name).is_file())
    };
    if exists("/etc/pam.d") || exists("/usr/lib/pam.d") {
        OWN_SERVICE
    } else {
        DEFAULT_SERVICE
    }
}

/// What the modules of PAM get to know, and what they have to say.
struct Dialog<'a> {
    password: &'a str,
    messages: Vec<String>,
}

/// `directory` replaces the one with the rules of the system.
fn check(service: &CStr, directory: Option<&CStr>, user: &CStr, password: &str) -> Verdict {
    if password.contains('\0') {
        return Err("Wrong password".into());
    }
    let mut dialog = Dialog {
        password,
        messages: Vec::new(),
    };
    let conversation = pam::Conversation {
        function: converse,
        data: (&raw mut dialog).cast(),
    };
    let mut handle = ptr::null_mut();
    // SAFETY: All strings end with a zero. The conversation and its data live until `pam_end`,
    // and are only used by the calls in between, on this thread.
    let (result, error) = unsafe {
        let mut result = pam::pam_start_confdir(
            service.as_ptr(),
            user.as_ptr(),
            &conversation,
            directory.map_or(ptr::null(), CStr::as_ptr),
            &mut handle,
        );
        if result != pam::SUCCESS || handle.is_null() {
            return Err("The password cannot be checked".into());
        }
        result = pam::pam_authenticate(handle, 0);
        if result == pam::SUCCESS {
            // Renews tickets, such as those of Kerberos. The password was right either way.
            pam::pam_setcred(handle, pam::REFRESH_CREDENTIALS);
        }
        let error = pam::pam_strerror(handle, result);
        let error = match error.is_null() {
            true => String::new(),
            false => CStr::from_ptr(error).to_string_lossy().into_owned(),
        };
        pam::pam_end(handle, result);
        (result, error)
    };
    if result == pam::SUCCESS {
        return Ok(());
    }
    let message = dialog
        .messages
        .iter()
        .flat_map(|message| message.split_whitespace())
        .collect::<Vec<_>>()
        .join(" ");
    Err(match result {
        // Such as that there were too many attempts.
        _ if !message.is_empty() => message,
        pam::WRONG_PASSWORD => "Wrong password".into(),
        _ => error,
    })
}

/// Answers the questions of the modules.
extern "C" fn converse(
    count: c_int,
    messages: *mut *const pam::Message,
    responses: *mut *mut pam::Response,
    data: *mut c_void,
) -> c_int {
    let count = usize::try_from(count).unwrap_or_default();
    if count == 0
        || count > pam::MAX_MESSAGES
        || messages.is_null()
        || responses.is_null()
        || data.is_null()
    {
        return pam::CONVERSATION_ERROR;
    }
    // SAFETY: `data` is the dialog that `check` passed, which nobody else uses meanwhile. PAM
    // passes `count` valid messages, and takes over the answers, which it releases with `free`.
    unsafe {
        let dialog = &mut *data.cast::<Dialog>();
        let answers = libc::calloc(count, size_of::<pam::Response>()).cast::<pam::Response>();
        if answers.is_null() {
            return pam::BUFFER_ERROR;
        }
        for index in 0..count {
            let message = &**messages.add(index);
            let is_answered = match message.style {
                pam::ASK_HIDDEN => {
                    let text = copy(dialog.password);
                    (*answers.add(index)).text = text;
                    !text.is_null()
                }
                pam::SHOW_ERROR | pam::SHOW_TEXT => {
                    if !message.text.is_null() {
                        let text = CStr::from_ptr(message.text).to_string_lossy();
                        dialog.messages.push(text.into_owned());
                    }
                    true
                }
                // Nothing else can be answered with a password.
                _ => false,
            };
            if !is_answered {
                release(answers, count);
                return pam::CONVERSATION_ERROR;
            }
        }
        *responses = answers;
    }
    pam::SUCCESS
}

/// Returns a copy that C can release, or null.
fn copy(text: &str) -> *mut c_char {
    // SAFETY: The new memory has room for the text and the zero that `calloc` leaves behind it.
    unsafe {
        let copy = libc::calloc(text.len() + 1, 1).cast::<u8>();
        if !copy.is_null() {
            ptr::copy_nonoverlapping(text.as_ptr(), copy, text.len());
        }
        copy.cast()
    }
}

/// # Safety
///
/// `answers` has to come from `calloc` with room for `count` answers.
unsafe fn release(answers: *mut pam::Response, count: usize) {
    // SAFETY: Guaranteed by the caller. The texts are null or come from `copy`.
    unsafe {
        for index in 0..count {
            let text = (*answers.add(index)).text;
            if !text.is_null() {
                libc::explicit_bzero(text.cast(), libc::strlen(text));
                libc::free(text.cast());
            }
        }
        libc::free(answers.cast());
    }
}

#[cfg(test)]
mod tests {
    use std::{
        env, fs,
        os::unix::{ffi::OsStrExt, fs::PermissionsExt},
        path::PathBuf,
        process,
    };

    use super::*;

    /// A directory with rules, so that the tests neither need nor affect real accounts.
    struct Rules(PathBuf);

    impl Rules {
        fn new(name: &str, rules: &str) -> Self {
            let directory = env::temp_dir().join(format!("rillway-{name}-{}", process::id()));
            fs::create_dir_all(&directory).unwrap();
            fs::write(directory.join("test"), rules).unwrap();
            Self(directory)
        }

        fn check(&self, password: &str) -> Verdict {
            let directory = CString::new(self.0.as_os_str().as_bytes()).unwrap();
            let user = CString::new(User::current().unwrap().name).unwrap();
            check(c"test", Some(&directory), &user, password)
        }
    }

    impl Drop for Rules {
        fn drop(&mut self) {
            // Only leaves something behind in the directory for temporary files.
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn only_the_right_password_is_accepted() {
        let rules = Rules::new("password", "");
        let script = rules.0.join("check.sh");
        // PAM ends the password with a zero.
        let text = "#!/bin/sh\n[ \"$(tr -d '\\0')\" = 'pässword 1' ]\n";
        fs::write(&script, text).unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
        let line = format!(
            "auth required pam_exec.so quiet expose_authtok {}\n",
            script.display()
        );
        fs::write(rules.0.join("test"), line).unwrap();
        assert_eq!(rules.check("pässword 1"), Ok(()));
        for wrong in ["", "pässword", "pässword 12", "pässword 1\0"] {
            assert!(rules.check(wrong).is_err(), "{wrong:?} was accepted");
        }
    }

    #[test]
    fn the_rules_decide() {
        let denied = Rules::new("deny", "auth required pam_deny.so\n");
        assert_eq!(denied.check("any"), Err("Wrong password".into()));
        // Nothing that is missing or broken may let anybody in.
        let broken = Rules::new("broken", "auth required pam_does_not_exist.so\n");
        assert!(broken.check("any").is_err());
        let empty = Rules::new("empty", "");
        assert!(empty.check("any").is_err());
    }

    #[test]
    fn modules_can_explain_themselves() {
        let rules = Rules::new("message", "");
        let line = "auth optional pam_echo.so Too many\\n attempts\nauth required pam_deny.so\n";
        fs::write(rules.0.join("test"), line).unwrap();
        let message = rules.check("any").unwrap_err();
        assert!(message.starts_with("Too many"), "{message:?}");
    }

    #[test]
    fn the_current_user_has_a_name() {
        assert!(!User::current().unwrap().name.is_empty());
    }
}
