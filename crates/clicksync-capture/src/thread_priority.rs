//! Current-thread priority scope. No timers, retry loops, or per-report work.
use std::{io, marker::PhantomData, rc::Rc};
use windows_sys::Win32::System::Threading::{
    GetCurrentThread, GetThreadPriority, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
    THREAD_PRIORITY_HIGHEST,
};

pub struct ThreadPriority {
    target: i32,
    original: Option<i32>,
    requested: bool,
    applied: bool,
    query_failed: bool,
    warned: bool,
    // A pseudo-handle refers to the calling thread, so the scope must not move threads.
    _owner: PhantomData<Rc<()>>,
}

impl ThreadPriority {
    pub fn highest() -> Self {
        Self::new(THREAD_PRIORITY_HIGHEST)
    }
    pub fn below_normal() -> Self {
        Self::new(THREAD_PRIORITY_BELOW_NORMAL)
    }

    fn new(target: i32) -> Self {
        Self {
            target,
            original: None,
            requested: false,
            applied: false,
            query_failed: false,
            warned: false,
            _owner: PhantomData,
        }
    }

    /// Returns only the first error. Callers choose a non-capture reporting path.
    pub fn set_active(&mut self, active: bool) -> Option<io::Error> {
        self.set_with(active, current, set_current)
    }

    fn set_with(
        &mut self,
        active: bool,
        get: impl FnOnce() -> io::Result<i32>,
        set: impl FnOnce(i32) -> io::Result<()>,
    ) -> Option<io::Error> {
        if self.requested == active {
            return None;
        }
        self.requested = active;
        let result = (|| {
            if active {
                if self.query_failed {
                    return Ok(());
                }
                if self.original.is_none() {
                    match get() {
                        Ok(value) => self.original = Some(value),
                        Err(error) => {
                            self.query_failed = true;
                            return Err(error);
                        }
                    }
                }
                if !self.applied {
                    set(self.target)?;
                    self.applied = true;
                }
            } else {
                self.restore_with(set)?;
            }
            Ok(())
        })();
        if let Err(error) = result
            && !self.warned
        {
            self.warned = true;
            Some(error)
        } else {
            None
        }
    }

    fn restore_with(&mut self, set: impl FnOnce(i32) -> io::Result<()>) -> io::Result<()> {
        if self.applied {
            set(self.original.expect("applied priority has an original value"))?;
            self.applied = false;
        }
        Ok(())
    }
}

impl Drop for ThreadPriority {
    fn drop(&mut self) {
        // A failed earlier restore leaves `applied` true even though the requested
        // state is already inactive. Make one final attempt at scope exit only.
        let _ = self.restore_with(set_current);
    }
}

fn current() -> io::Result<i32> {
    let value = unsafe { GetThreadPriority(GetCurrentThread()) };
    // Win32 THREAD_PRIORITY_ERROR_RETURN is MAXLONG; no extra API feature needed.
    if value == i32::MAX {
        Err(io::Error::last_os_error())
    } else {
        Ok(value)
    }
}

fn set_current(value: i32) -> io::Result<()> {
    if unsafe { SetThreadPriority(GetCurrentThread(), value) } == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn transitions_only_query_once_and_restore_the_original_priority() {
        let mut scope = ThreadPriority::highest();
        assert!(
            scope
                .set_with(
                    true,
                    || Ok(THREAD_PRIORITY_BELOW_NORMAL),
                    |n| {
                        assert_eq!(n, THREAD_PRIORITY_HIGHEST);
                        Ok(())
                    }
                )
                .is_none()
        );
        assert!(
            scope
                .set_with(
                    true,
                    || panic!("repeated query"),
                    |_| panic!("repeated set")
                )
                .is_none()
        );
        assert!(
            scope
                .set_with(
                    false,
                    || panic!("restore query"),
                    |n| {
                        assert_eq!(n, THREAD_PRIORITY_BELOW_NORMAL);
                        Ok(())
                    }
                )
                .is_none()
        );
        assert!(
            scope
                .set_with(true, || panic!("second query"), |_| Ok(()))
                .is_none()
        );
        scope.set_with(false, || unreachable!(), |_| Ok(()));
    }

    #[test]
    fn failed_setting_warns_once_and_does_not_retry_the_same_state() {
        let mut scope = ThreadPriority::below_normal();
        assert!(
            scope
                .set_with(true, || Ok(0), |_| Err(io::Error::from_raw_os_error(5)))
                .is_some()
        );
        assert!(!scope.applied);
        assert!(scope.set_with(true, || panic!(), |_| panic!()).is_none());
        scope.set_with(false, || panic!(), |_| panic!());
        assert!(
            scope
                .set_with(true, || panic!(), |_| Err(io::Error::from_raw_os_error(5)))
                .is_none()
        );
        scope.set_with(false, || panic!(), |_| panic!());
    }

    #[test]
    fn failed_query_never_changes_priority_or_queries_again() {
        let mut scope = ThreadPriority::highest();
        assert!(
            scope
                .set_with(true, || Err(io::Error::from_raw_os_error(5)), |_| panic!())
                .is_some()
        );
        scope.set_with(false, || panic!(), |_| panic!());
        assert!(scope.set_with(true, || panic!(), |_| panic!()).is_none());
        scope.set_with(false, || panic!(), |_| panic!());
    }

    #[test]
    fn failed_restore_waits_for_scope_exit_instead_of_retrying_steady_state() {
        let mut scope = ThreadPriority::highest();
        scope.set_with(true, || Ok(0), |_| Ok(()));
        assert!(
            scope
                .set_with(false, || panic!(), |_| Err(io::Error::from_raw_os_error(5)))
                .is_some()
        );
        assert!(scope.applied);
        assert!(scope.set_with(false, || panic!(), |_| panic!()).is_none());
        // Drop uses the actual applied state, not the last requested state.
        scope
            .restore_with(|value| {
                assert_eq!(value, 0);
                Ok(())
            })
            .unwrap();
        assert!(!scope.applied);
        scope.restore_with(|_| panic!("already restored")).unwrap();
    }

    #[test]
    fn native_scope_restores_priority_on_drop() {
        std::thread::spawn(|| {
            let original = current().unwrap();
            {
                let mut scope = ThreadPriority::below_normal();
                assert!(scope.set_active(true).is_none());
                assert_eq!(current().unwrap(), THREAD_PRIORITY_BELOW_NORMAL);
            }
            assert_eq!(current().unwrap(), original);
        })
        .join()
        .unwrap();
    }
}
