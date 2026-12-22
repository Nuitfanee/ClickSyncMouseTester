use crate::{backend::SessionPrefix, chart::ChartResult, product::Settings};
use clicksync_core::{SessionConfig, SessionSnapshot, SharedByteBudget};
use serde::Serialize;
use std::{
    fs::{File, OpenOptions},
    io::{BufReader, BufWriter, Write, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, mpsc},
    thread::{self, JoinHandle},
    time::Duration,
};

pub enum FileRequest {
    ImportAnalysis {
        path: PathBuf,
        operation: u64,
        budget: Arc<SharedByteBudget>,
        existing: Vec<(Arc<SessionSnapshot>, Option<f64>)>,
    },
    ConvertRange {
        snapshots: Vec<Arc<SessionSnapshot>>,
        range: (f64, f64),
        logical: bool,
        operation: u64,
    },
    Export {
        path: PathBuf,
        snapshot: Arc<SessionSnapshot>,
        cpi: Option<f64>,
    },
    Query {
        result: Arc<ChartResult>,
        key: u32,
        range: std::ops::Range<usize>,
    },
    Settings(Settings),
}
#[derive(Clone, Serialize)]
pub struct QuerySummary {
    pub request_id: u64,
    pub key: u32,
    pub generation: u64,
    pub end: usize,
    pub range: std::ops::Range<usize>,
    pub record_count: usize,
    pub distribution: Option<clicksync_chart::analysis::statistics::Distribution>,
    pub residual_distribution: Option<clicksync_chart::analysis::statistics::Distribution>,
    pub sum_x: i64,
    pub sum_y: i64,
}
pub enum FileResult {
    ImportedAnalysis {
        group: crate::product::performance_analysis::Group,
        operation: u64,
    },
    Duplicate {
        operation: u64,
    },
    ConvertedRange {
        operation: u64,
        range: Option<(f64, f64)>,
    },
    Saved(PathBuf),
    Query(QuerySummary),
}

pub struct FileWorker {
    sender: Option<mpsc::SyncSender<(FileRequest, Arc<FileProgress>)>>,
    receiver: mpsc::Receiver<Result<FileResult, String>>,
    thread: Option<JoinHandle<()>>,
    progress: Mutex<Arc<FileProgress>>,
    inflight: std::sync::atomic::AtomicBool,
}

#[derive(Default)]
pub struct FileProgress {
    cancelled: std::sync::atomic::AtomicBool,
    bytes_read: std::sync::atomic::AtomicU64,
    total_bytes: std::sync::atomic::AtomicU64,
}
impl FileProgress {
    pub fn bytes(&self) -> (u64, u64) {
        use std::sync::atomic::Ordering::Acquire;
        (self.bytes_read.load(Acquire), self.total_bytes.load(Acquire))
    }
    pub fn cancel(&self) { self.cancelled.store(true, std::sync::atomic::Ordering::Release); }
    fn check(&self) -> std::io::Result<()> {
        if self.cancelled.load(std::sync::atomic::Ordering::Acquire) {
            Err(std::io::Error::other("file operation cancelled"))
        } else { Ok(()) }
    }
}

struct ImportReader<R> { inner: R, progress: Arc<FileProgress> }
impl<R: Read> Read for ImportReader<R> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        self.progress.check()?;
        let count = self.inner.read(buffer)?;
        self.progress.bytes_read.fetch_add(count as u64, std::sync::atomic::Ordering::Relaxed);
        Ok(count)
    }
}
impl<R: Seek> Seek for ImportReader<R> {
    fn seek(&mut self, position: SeekFrom) -> std::io::Result<u64> {
        self.progress.check()?;
        self.inner.seek(position)
    }
}
impl FileWorker {
    pub fn spawn() -> Self {
        let (sender, requests) = mpsc::sync_channel(1);
        let (results, receiver) = mpsc::sync_channel(1);
        let progress = Arc::new(FileProgress::default());
        let thread = thread::spawn(move || {
            while let Ok((request, progress)) = requests.recv() {
                let result = execute_with_progress(request, progress);
                if results.send(result).is_err() {
                    break;
                }
            }
        });
        Self {
            sender: Some(sender),
            receiver,
            thread: Some(thread),
            progress: Mutex::new(progress),
            inflight: std::sync::atomic::AtomicBool::new(false),
        }
    }
    pub fn submit(&self, request: FileRequest) -> Result<(), String> {
        use std::sync::atomic::Ordering::{AcqRel, Acquire, Release};
        let sender = self.sender.as_ref().ok_or("file worker closed")?;
        self.inflight.compare_exchange(false, true, AcqRel, Acquire)
            .map_err(|_| "file worker busy")?;
        let progress = Arc::new(FileProgress::default());
        if let Err(error) = sender.try_send((request, progress.clone())) {
            self.inflight.store(false, Release);
            return Err(error.to_string());
        }
        *self.progress.lock().expect("file progress") = progress;
        Ok(())
    }
    pub fn take(&self) -> Option<Result<FileResult, String>> {
        let result = self.receiver.try_recv().ok()?;
        // Cancellation also wins after parsing completed but before the UI
        // consumes the result. Never replace the session with a cancelled import.
        let result = if matches!(&result,
            Ok(FileResult::ImportedAnalysis { .. } | FileResult::Duplicate { .. })) {
            self.progress().check().map_err(|error| error.to_string()).and(result)
        } else { result };
        self.inflight.store(false, std::sync::atomic::Ordering::Release);
        Some(result)
    }
    pub fn progress(&self) -> Arc<FileProgress> {
        self.progress.lock().expect("file progress").clone()
    }
    /// Finish fixed-input operations and the latest unsaved preference value.
    pub fn finish(&mut self, settings: Option<Settings>) -> Result<(), String> {
        let mut failure = None;
        if let Some(settings) = settings
            && let Some(sender) = &self.sender
        {
            let mut request = (FileRequest::Settings(settings), Arc::new(FileProgress::default()));
            loop {
                match sender.try_send(request) {
                    Ok(()) => break,
                    Err(mpsc::TrySendError::Full(pending)) => {
                        request = pending;
                        if let Ok(Err(error)) =
                            self.receiver.recv_timeout(Duration::from_millis(10))
                        {
                            failure.get_or_insert(error);
                        }
                    }
                    Err(mpsc::TrySendError::Disconnected(_)) => {
                        failure
                            .get_or_insert("file worker disconnected before settings save".into());
                        break;
                    }
                }
            }
        }
        self.sender.take();
        if let Some(thread) = self.thread.take() {
            while !thread.is_finished() {
                if let Ok(Err(error)) = self.receiver.recv_timeout(Duration::from_millis(10)) {
                    failure.get_or_insert(error);
                }
            }
            while let Ok(result) = self.receiver.try_recv() {
                if let Err(error) = result {
                    failure.get_or_insert(error);
                }
            }
            if thread.join().is_err() {
                failure.get_or_insert("file worker panicked".into());
            }
        }
        failure.map_or(Ok(()), Err)
    }
}
impl Drop for FileWorker {
    fn drop(&mut self) {
        let _ = self.finish(None);
    }
}
pub fn execute(request: FileRequest) -> Result<FileResult, String> {
    execute_with_progress(request, Arc::new(FileProgress::default()))
}
fn execute_with_progress(request: FileRequest, progress: Arc<FileProgress>) -> Result<FileResult, String> {
    match request {
        FileRequest::ConvertRange {
            snapshots,
            range,
            logical,
            operation,
        } => Ok(FileResult::ConvertedRange {
            operation,
            range: crate::product::performance_analysis::convert_group_range(
                &snapshots.iter().map(Arc::as_ref).collect::<Vec<_>>(),
                range,
                logical,
            ),
        }),
        FileRequest::ImportAnalysis {
            path,
            operation,
            budget,
            existing,
        } => {
            let file = File::open(path).map_err(|error| error.to_string())?;
            // The existing importer reads two passes. Count I/O, not parsed rows.
            let total = file.metadata().map_err(|e| e.to_string())?.len().saturating_mul(2);
            progress.total_bytes.store(total, std::sync::atomic::Ordering::Release);
            let imported = clicksync_core::exchange::import_reader_with_limits(
                BufReader::with_capacity(65536, ImportReader { inner: file, progress: progress.clone() }),
                SessionConfig::default(),
                budget,
                clicksync_core::exchange::ImportLimits { max_bytes: 4 * 1024 * 1024 * 1024 },
            )
            .map_err(|error| error.to_string())?;
            progress.check().map_err(|e| e.to_string())?;
            let snapshot = Arc::new(imported.snapshot);
            let cpi = imported.effective_cpi;
            for (previous, previous_cpi) in &existing {
                if crate::product::performance_analysis::same_group_cancellable(
                    &snapshot,
                    cpi,
                    previous,
                    *previous_cpi,
                    || progress.check(),
                ).map_err(|error| error.to_string())? {
                    progress.check().map_err(|error| error.to_string())?;
                    return Ok(FileResult::Duplicate { operation });
                }
            }
            let identity = crate::product::performance_analysis::group_identity_cancellable(
                &snapshot, cpi, || progress.check(),
            ).map_err(|error| error.to_string())?;
            progress.check().map_err(|error| error.to_string())?;
            Ok(FileResult::ImportedAnalysis {
                group: crate::product::performance_analysis::Group {
                    key: 0,
                    snapshot,
                    cpi,
                    identity,
                },
                operation,
            })
        }
        FileRequest::Export {
            path,
            snapshot,
            cpi,
        } => {
            atomic_file(&path, |file| {
                let mut writer = BufWriter::with_capacity(65536, file);
                clicksync_core::exchange::export_writer(&mut writer, &snapshot, cpi, &utc_now())
                    .map_err(|e| e.to_string())?;
                writer.flush().map_err(|e| e.to_string())
            })?;
            Ok(FileResult::Saved(path))
        }
        FileRequest::Settings(mut settings) => {
            settings.validate();
            let path = Settings::path();
            std::fs::create_dir_all(path.parent().unwrap()).map_err(|e| e.to_string())?;
            atomic_file(&path, |file| {
                serde_json::to_writer(file, &settings).map_err(|e| e.to_string())
            })?;
            Ok(FileResult::Saved(path))
        }
        FileRequest::Query { result, key, range } => {
            let summary = result.query_summary(key, range.clone(), &|| progress.check().is_err())?;
            let snapshot = result.snapshot(key)?;
            Ok(FileResult::Query(QuerySummary {
                request_id: result.request.id,
                key,
                generation: snapshot.generation(),
                end: snapshot.event_count(),
                range,
                record_count: summary.record_count,
                distribution: summary.distribution,
                residual_distribution: summary.residual_distribution,
                sum_x: summary.sum_x,
                sum_y: summary.sum_y,
            }))
        }
    }
}
pub fn imported_prefix(
    snapshot: Arc<SessionSnapshot>,
    key: u32,
    identity: u64,
) -> Arc<SessionPrefix> {
    Arc::new(SessionPrefix {
        generation: identity,
        received_sequence: snapshot.event_count() as u64,
        received_records: snapshot.event_count() as u64,
        phase: crate::backend::CapturePhase::Stopped,
        complete: snapshot.integrity() == clicksync_core::session::CaptureIntegrity::Complete,
        datasets: vec![(key, snapshot)],
    })
}
pub fn atomic_file(
    path: &Path,
    write: impl FnOnce(&mut File) -> Result<(), String>,
) -> Result<(), String> {
    let parent = path.parent().ok_or("invalid destination")?;
    let temporary = parent.join(format!(
        ".clicksync-{}-{}.tmp",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|e| e.to_string())?
            .as_nanos()
    ));
    let result = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)
            .map_err(|e| e.to_string())?;
        write(&mut file)?;
        file.sync_all().map_err(|e| e.to_string())?;
        drop(file);
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStrExt;
            use windows::Win32::Storage::FileSystem::{
                MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
            };
            let from: Vec<u16> = temporary.as_os_str().encode_wide().chain([0]).collect();
            let to: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
            unsafe {
                MoveFileExW(
                    windows::core::PCWSTR(from.as_ptr()),
                    windows::core::PCWSTR(to.as_ptr()),
                    MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
                )
            }
            .map_err(|e| e.to_string())?;
        }
        #[cfg(not(windows))]
        std::fs::rename(&temporary, path).map_err(|e| e.to_string())?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    result
}
fn utc_now() -> String {
    let time = unsafe { windows::Win32::System::SystemInformation::GetSystemTime() };
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
        time.wYear,
        time.wMonth,
        time.wDay,
        time.wHour,
        time.wMinute,
        time.wSecond,
        time.wMilliseconds
    )
}

#[cfg(test)]
mod progress_tests {
    use super::*;
    use std::sync::atomic::Ordering;

    #[test]
    fn rejected_submit_does_not_reset_active_cancel_or_progress() {
        let worker = FileWorker::spawn();
        let request = || FileRequest::ConvertRange {
            snapshots: Vec::new(), range: (0.0, 1.0), logical: true, operation: 1,
        };
        worker.submit(request()).unwrap();
        let first = worker.progress();
        first.bytes_read.store(123, Ordering::Release);
        first.cancel();
        assert!(worker.submit(request()).is_err());
        assert!(Arc::ptr_eq(&first, &worker.progress()));
        assert_eq!(first.bytes().0, 123);
        assert!(first.check().is_err());
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while worker.take().is_none() {
            assert!(std::time::Instant::now() < deadline);
            std::thread::yield_now();
        }
        worker.submit(request()).unwrap();
        assert!(!Arc::ptr_eq(&first, &worker.progress()));
        assert!(worker.progress().check().is_ok());
    }

    #[test]
    fn cancellation_after_worker_completion_still_blocks_import_commit() {
        let (sender, _) = mpsc::sync_channel(1);
        let (results, receiver) = mpsc::sync_channel(1);
        let progress = Arc::new(FileProgress::default());
        let worker = FileWorker {
            sender: Some(sender), receiver, thread: None,
            progress: Mutex::new(progress.clone()),
            inflight: std::sync::atomic::AtomicBool::new(true),
        };
        results.send(Ok(FileResult::Duplicate { operation: 1 })).unwrap();
        progress.cancel();
        assert!(worker.take().unwrap().is_err());
    }
}
