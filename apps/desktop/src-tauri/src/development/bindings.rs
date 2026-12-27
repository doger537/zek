use super::git::Checkout;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs::{File, OpenOptions},
    path::Path,
};
use uuid::Uuid;

#[derive(Default)]
pub(super) struct Bindings {
    entries: HashMap<Uuid, Bound>,
}

struct Bound {
    checkout: Checkout,
    _guard: File,
}

impl Bindings {
    pub fn get(&self, task: &Uuid) -> Option<&Checkout> {
        self.entries.get(task).map(|bound| &bound.checkout)
    }
    pub fn remove(&mut self, task: &Uuid) {
        self.entries.remove(task);
    }
    pub fn bind(
        &mut self,
        task: Uuid,
        checkout: Checkout,
        locks: &Path,
    ) -> Result<(), &'static str> {
        if self
            .entries
            .iter()
            .any(|(id, bound)| *id != task && bound.checkout.identity == checkout.identity)
        {
            return Err("WORKTREE_IN_USE");
        }
        if let Some(bound) = self
            .entries
            .get_mut(&task)
            .filter(|bound| bound.checkout.identity == checkout.identity)
        {
            bound.checkout = checkout;
            return Ok(());
        }
        std::fs::create_dir_all(locks).map_err(|_| "WORKTREE_LOCK_UNAVAILABLE")?;
        let identity = checkout.identity.to_str().ok_or("PATH_UNAVAILABLE")?;
        let key = if cfg!(windows) {
            identity.to_lowercase()
        } else {
            identity.to_owned()
        };
        let guard = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(locks.join(format!("{:x}.lock", Sha256::digest(key.as_bytes()))))
            .map_err(|_| "WORKTREE_LOCK_UNAVAILABLE")?;
        guard.try_lock().map_err(|_| "WORKTREE_IN_USE")?;
        self.entries.insert(
            task,
            Bound {
                checkout,
                _guard: guard,
            },
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn checkout(identity: PathBuf) -> Checkout {
        Checkout {
            directory: identity.clone(),
            identity,
            branch: "task/work".into(),
            linked: true,
        }
    }

    #[test]
    fn exclusive_between_tasks_and_studio_instances_until_unbound() {
        let temp = tempfile::tempdir().unwrap();
        let locks = temp.path().join("locks");
        let identity = temp.path().join("git-worktree");
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let mut first = Bindings::default();
        let mut second = Bindings::default();
        first.bind(a, checkout(identity.clone()), &locks).unwrap();
        first.bind(a, checkout(identity.clone()), &locks).unwrap();
        assert_eq!(
            first
                .bind(b, checkout(identity.clone()), &locks)
                .unwrap_err(),
            "WORKTREE_IN_USE"
        );
        assert_eq!(
            second
                .bind(b, checkout(identity.clone()), &locks)
                .unwrap_err(),
            "WORKTREE_IN_USE"
        );
        first.remove(&a);
        second.bind(b, checkout(identity.clone()), &locks).unwrap();
        drop(second);
        first.bind(a, checkout(identity), &locks).unwrap();
    }

    #[test]
    fn failed_rebinding_keeps_the_previous_binding_and_lock() {
        let temp = tempfile::tempdir().unwrap();
        let locks = temp.path().join("locks");
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let left = temp.path().join("left");
        let right = temp.path().join("right");
        let mut first = Bindings::default();
        let mut other = Bindings::default();
        first.bind(a, checkout(left.clone()), &locks).unwrap();
        other.bind(b, checkout(right.clone()), &locks).unwrap();
        assert_eq!(
            first.bind(a, checkout(right), &locks).unwrap_err(),
            "WORKTREE_IN_USE"
        );
        assert_eq!(first.get(&a).unwrap().identity, left);
        assert_eq!(
            other
                .bind(Uuid::new_v4(), checkout(left), &locks)
                .unwrap_err(),
            "WORKTREE_IN_USE"
        );
    }
}
