//! Bound upload I/O and completion work per instance and across the server.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, Weak},
};

use axum::http::StatusCode;
use tokio::{
    sync::{OwnedSemaphorePermit, Semaphore},
    time::timeout,
};
use uuid::Uuid;

use crate::error::AppError;

#[derive(Clone)]
pub struct UploadAdmission {
    global: Arc<Semaphore>,
    per_instance_limit: usize,
    instances: Arc<Mutex<HashMap<Uuid, Weak<Semaphore>>>>,
}

pub(crate) struct UploadPermit {
    _global: OwnedSemaphorePermit,
    _instance: OwnedSemaphorePermit,
}

impl UploadAdmission {
    pub fn new(global_limit: usize, per_instance_limit: usize) -> Self {
        Self {
            global: Arc::new(Semaphore::new(global_limit)),
            per_instance_limit,
            instances: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    fn instance_semaphore(&self, instance_id: Uuid) -> Arc<Semaphore> {
        let mut instances = self
            .instances
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        instances.retain(|_, semaphore| semaphore.strong_count() > 0);
        if let Some(semaphore) = instances.get(&instance_id).and_then(Weak::upgrade) {
            return semaphore;
        }
        let semaphore = Arc::new(Semaphore::new(self.per_instance_limit));
        instances.insert(instance_id, Arc::downgrade(&semaphore));
        semaphore
    }

    pub(crate) fn try_acquire(&self, instance_id: Uuid) -> Result<UploadPermit, AppError> {
        let global = self.global.clone().try_acquire_owned().map_err(|_| {
            AppError::too_many_requests_with_message(1, "completion capacity is busy")
        })?;
        let instance = self
            .instance_semaphore(instance_id)
            .try_acquire_owned()
            .map_err(|_| {
                AppError::too_many_requests_with_message(1, "instance completion capacity is busy")
            })?;
        Ok(UploadPermit {
            _global: global,
            _instance: instance,
        })
    }

    pub(super) async fn acquire(&self, instance_id: Uuid) -> Result<UploadPermit, AppError> {
        let instance = self.instance_semaphore(instance_id);
        let wait = async {
            // Waiting for one instance must leave other instances free to perform I/O.
            let instance = instance.acquire_owned().await;
            let global = self.global.clone().acquire_owned().await;
            match (global, instance) {
                (Ok(global), Ok(instance)) => Ok(UploadPermit {
                    _global: global,
                    _instance: instance,
                }),
                _ => Err(AppError::new(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "upload admission is unavailable",
                )),
            }
        };
        timeout(std::time::Duration::from_secs(30), wait)
            .await
            .map_err(|_| AppError::too_many_requests_with_message(5, "upload capacity is busy"))?
    }
}

pub(crate) async fn run_completion<T: Send + 'static>(
    permit: UploadPermit,
    work: impl std::future::Future<Output = Result<T, AppError>> + Send + 'static,
) -> Result<T, AppError> {
    tokio::spawn(async move {
        let _permit = permit;
        work.await
    })
    .await
    .map_err(|error| {
        AppError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("upload completion task failed: {error}"),
        )
    })?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn cancelled_completion_retains_its_instance_and_global_work_slots() {
        let admission = UploadAdmission::new(2, 1);
        let instance = Uuid::new_v4();
        let (started, running) = tokio::sync::oneshot::channel();
        let (complete, done) = tokio::sync::oneshot::channel();
        let caller = tokio::spawn(run_completion(
            admission.try_acquire(instance).unwrap(),
            async move {
                started.send(()).unwrap();
                done.await.unwrap();
                Ok(())
            },
        ));
        running.await.unwrap();
        caller.abort();
        assert!(caller.await.unwrap_err().is_cancelled());
        assert!(admission.try_acquire(instance).is_err());
        let other = admission.try_acquire(Uuid::new_v4()).unwrap();
        assert!(admission.try_acquire(Uuid::new_v4()).is_err());
        complete.send(()).unwrap();
        timeout(std::time::Duration::from_secs(1), async {
            while admission.try_acquire(instance).is_err() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        drop(other);
        assert_eq!(admission.global.available_permits(), 2);
    }
    #[tokio::test]
    async fn queued_instance_does_not_reserve_another_instances_upload_slot() {
        let admission = UploadAdmission::new(2, 1);
        let instance = Uuid::new_v4();
        let first = admission.acquire(instance).await.unwrap();
        {
            let waiting = admission.acquire(instance);
            tokio::pin!(waiting);
            assert!(
                timeout(std::time::Duration::from_millis(20), &mut waiting)
                    .await
                    .is_err()
            );
            assert_eq!(admission.global.available_permits(), 1);
            let other = timeout(
                std::time::Duration::from_secs(1),
                admission.acquire(Uuid::new_v4()),
            )
            .await
            .expect("an idle instance must be able to use the remaining slot")
            .unwrap();
            drop(other);
        }
        drop(first);
        assert_eq!(admission.global.available_permits(), 2);
    }

    #[tokio::test]
    async fn cancelling_a_global_wait_releases_the_instance_admission() {
        let admission = UploadAdmission::new(1, 1);
        let first = admission.acquire(Uuid::new_v4()).await.unwrap();
        let other_instance = Uuid::new_v4();
        {
            let waiting = admission.acquire(other_instance);
            tokio::pin!(waiting);
            assert!(
                timeout(std::time::Duration::from_millis(20), &mut waiting)
                    .await
                    .is_err()
            );
        }
        drop(first);
        let other = timeout(
            std::time::Duration::from_secs(1),
            admission.acquire(other_instance),
        )
        .await
        .expect("cancelled requests must release instance capacity")
        .unwrap();
        drop(other);
        assert_eq!(admission.global.available_permits(), 1);
    }
}
