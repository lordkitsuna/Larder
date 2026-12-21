//! Group commit of files (D-052): every commit of a library updates the
//! library's row, so commits of one library run one after another, each
//! waiting for its WAL flush. Commits of one library and author that arrive
//! while another is being committed wait in a queue and are committed
//! together, as one change.

use std::collections::HashMap;
use std::collections::HashSet;
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::Mutex;

use larder_core::LibraryId;
use larder_core::UserId;
use tokio::sync::oneshot;

use crate::database::Database;
use crate::database::DatabaseError;
use crate::files::CommittedFile;
use crate::files::FileCommit;
use crate::tree::TreeError;

/// Files in one change at most.
const MAX_BATCH: usize = 1000;

type Key = (LibraryId, UserId);

/// A commit and where its result goes.
#[derive(Debug)]
struct Waiting {
    commit: FileCommit,
    reply: oneshot::Sender<Result<CommittedFile, TreeError>>,
}

/// The queues of commits waiting, by library and author. A queue exists
/// while a task commits from it.
#[derive(Debug, Default)]
pub(crate) struct CommitQueues(Mutex<HashMap<Key, VecDeque<Waiting>>>);

impl CommitQueues {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<Key, VecDeque<Waiting>>> {
        self.0
            .lock()
            .expect("nothing panics while holding the commit queues")
    }
}

/// Queues `commit` and waits for its result; starts the queue's task if
/// none runs.
pub(crate) async fn commit(
    database: &Database,
    library_id: LibraryId,
    author_id: UserId,
    commit: FileCommit,
) -> Result<CommittedFile, TreeError> {
    let key = (library_id, author_id);
    let (reply, answer) = oneshot::channel();
    let start = {
        let mut queues = database.commit_queues().lock();
        let waiting = Waiting { commit, reply };
        if let Some(queue) = queues.get_mut(&key) {
            queue.push_back(waiting);
            false
        } else {
            queues.insert(key, VecDeque::from([waiting]));
            true
        }
    };
    if start {
        let database = database.clone();
        tokio::spawn(async move { drain(&database, key).await });
    }
    answer
        .await
        .map_err(|_| TreeError::Database(DatabaseError::Query(sqlx::Error::WorkerCrashed)))?
}

/// Removes the queue if its task ends by panicking, so later commits start
/// a new one (the waiting ones get an error).
struct QueueGuard {
    queues: Arc<CommitQueues>,
    key: Key,
    armed: bool,
}

impl Drop for QueueGuard {
    fn drop(&mut self) {
        if self.armed {
            self.queues.lock().remove(&self.key);
        }
    }
}

/// Commits from the queue of `key` until it is empty, then removes it.
async fn drain(database: &Database, key: Key) {
    let mut guard = QueueGuard {
        queues: Arc::clone(database.commit_queues_arc()),
        key,
        armed: true,
    };
    loop {
        let batch = {
            let mut queues = database.commit_queues().lock();
            let Some(queue) = queues.get_mut(&key) else {
                break;
            };
            if queue.is_empty() {
                queues.remove(&key);
                break;
            }
            take_batch(queue)
        };
        commit_batch(database, key, batch).await;
    }
    guard.armed = false;
}

/// Up to [`MAX_BATCH`] commits from the front of `queue`, skipping a
/// second commit of a path already in the batch (one change can't hold
/// two versions of a file); skipped ones stay for the next batch.
fn take_batch(queue: &mut VecDeque<Waiting>) -> Vec<Waiting> {
    let mut batch = Vec::new();
    let mut paths = HashSet::new();
    let mut kept = VecDeque::new();
    while let Some(waiting) = queue.pop_front() {
        if batch.len() < MAX_BATCH
            && paths.insert((waiting.commit.parent, waiting.commit.name.clone()))
        {
            batch.push(waiting);
        } else {
            kept.push_back(waiting);
        }
    }
    *queue = kept;
    batch
}

/// Commits `batch` as one change; if the transaction itself fails, each
/// on its own, so one failure doesn't fail the others.
async fn commit_batch(database: &Database, (library_id, author_id): Key, batch: Vec<Waiting>) {
    let commits: Vec<&FileCommit> = batch.iter().map(|waiting| &waiting.commit).collect();
    if let Ok(results) = database
        .commit_files_now(library_id, author_id, &commits)
        .await
    {
        for (waiting, result) in batch.into_iter().zip(results) {
            let _ = waiting.reply.send(result);
        }
        return;
    }
    for waiting in batch {
        let result = match database
            .commit_files_now(library_id, author_id, &[&waiting.commit])
            .await
        {
            Ok(mut results) => {
                results
                    .pop()
                    .unwrap_or(Err(TreeError::Database(DatabaseError::Query(
                        sqlx::Error::RowNotFound,
                    ))))
            }
            Err(error) => Err(error),
        };
        let _ = waiting.reply.send(result);
    }
}
