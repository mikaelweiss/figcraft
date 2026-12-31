use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

struct Grants {
    address: String,
    files: HashMap<String, String>,
}

thread_local! {
    static CURRENT: RefCell<Option<Arc<Grants>>> = const { RefCell::new(None) };
}

struct Restore(Option<Arc<Grants>>);

impl Drop for Restore {
    fn drop(&mut self) {
        CURRENT.replace(self.0.take());
    }
}

pub fn with_grants<T>(address: String, files: HashMap<String, String>, call: impl FnOnce() -> T) -> T {
    let _restore = Restore(CURRENT.replace(Some(Arc::new(Grants { address, files }))));
    call()
}

pub(crate) fn inherit<T>(job: impl FnOnce() -> T) -> impl FnOnce() -> T {
    let grants = CURRENT.with_borrow(Clone::clone);
    move || {
        let _restore = Restore(CURRENT.replace(grants));
        job()
    }
}

pub(crate) fn credential(address: &str, file: &str) -> Option<String> {
    CURRENT.with_borrow(|current| {
        let grants = current.as_ref().filter(|grants| grants.address == address)?;
        grants.files.get(file).cloned()
    })
}

#[cfg(test)]
mod tests {
    use super::{HashMap, credential, inherit, with_grants};

    #[test]
    fn a_connection_keeps_its_callers_grant_for_retries_but_other_calls_do_not() {
        let open = || credential("wss://host:443/p/team/", "kit");
        let reconnect = with_grants("wss://host:443/p/team/".into(), HashMap::from([("kit".into(), "first".into())]), || {
            assert_eq!(open().as_deref(), Some("first"));
            assert_eq!(credential("wss://host:443/p/other/", "kit"), None);
            assert_eq!(credential("wss://host:443/p/team/", "other"), None);
            inherit(open)
        });
        assert_eq!(open(), None);
        with_grants("wss://host:443/p/team/".into(), HashMap::from([("kit".into(), "second".into())]), || {
            assert_eq!(reconnect().as_deref(), Some("first"));
            assert_eq!(open().as_deref(), Some("second"));
        });
    }
}
