use rrouter_core::{Fault, GatewayResult};
use rusqlite::{Connection, OpenFlags};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use tokio::sync::oneshot;

type Task = Box<dyn FnOnce(&mut Connection) + Send + 'static>;

const WORKER_QUEUE_CAPACITY: usize = 4096;

#[derive(Clone)]
pub struct SqliteWorker {
    tx: Arc<Mutex<Option<mpsc::SyncSender<Task>>>>,
    handle: Arc<Mutex<Option<thread::JoinHandle<()>>>>,
}

impl std::fmt::Debug for SqliteWorker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SqliteWorker").finish()
    }
}

impl SqliteWorker {
    pub fn spawn(mut conn: Connection) -> GatewayResult<Self> {
        let (tx, rx) = mpsc::sync_channel::<Task>(WORKER_QUEUE_CAPACITY);
        let handle = thread::Builder::new()
            .name("rrouter-sqlite".into())
            .spawn(move || {
                while let Ok(job) = rx.recv() {
                    job(&mut conn);
                }
            })
            .map_err(|e| {
                Fault::internal("failed to spawn sqlite worker thread").with_internal(e.to_string())
            })?;
        Ok(Self {
            tx: Arc::new(Mutex::new(Some(tx))),
            handle: Arc::new(Mutex::new(Some(handle))),
        })
    }

    fn sender(&self) -> GatewayResult<mpsc::SyncSender<Task>> {
        self.tx
            .lock()
            .ok()
            .and_then(|g| g.clone())
            .ok_or_else(|| Fault::internal("sqlite worker thread stopped"))
    }

    pub fn shutdown(&self) {
        if let Ok(mut guard) = self.tx.lock() {
            guard.take();
        }
        if let Ok(mut h_guard) = self.handle.lock() {
            if let Some(handle) = h_guard.take() {
                let _ = handle.join();
            }
        }
    }

    pub async fn call_async<T, F>(&self, f: F) -> GatewayResult<T>
    where
        T: Send + 'static,
        F: FnOnce(&mut Connection) -> GatewayResult<T> + Send + 'static,
    {
        let (reply_tx, reply_rx) = oneshot::channel();
        let job: Task = Box::new(move |conn| {
            let _ = reply_tx.send(f(conn));
        });
        let tx = self.sender()?;
        tokio::task::spawn_blocking(move || tx.send(job))
            .await
            .map_err(|_| Fault::internal("sqlite worker send task failed"))?
            .map_err(|_| Fault::internal("sqlite worker thread stopped"))?;
        reply_rx
            .await
            .map_err(|_| Fault::internal("sqlite worker cancelled response"))?
    }

    pub fn dispatch<F>(&self, f: F)
    where
        F: FnOnce(&mut Connection) + Send + 'static,
    {
        if let Ok(tx) = self.sender() {
            let _ = tx.try_send(Box::new(f));
        }
    }

    pub fn call<T, F>(&self, f: F) -> GatewayResult<T>
    where
        T: Send + 'static,
        F: FnOnce(&mut Connection) -> GatewayResult<T> + Send + 'static,
    {
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        let job: Task = Box::new(move |conn| {
            let _ = reply_tx.send(f(conn));
        });
        let tx = self.sender()?;
        tx.send(job)
            .map_err(|_| Fault::internal("sqlite worker thread stopped"))?;
        reply_rx
            .recv()
            .map_err(|_| Fault::internal("sqlite worker dropped response"))?
    }
}

#[derive(Clone)]
enum ReadPoolInner {
    Pool(mpsc::Sender<Task>),
    Shared(SqliteWorker),
}

#[derive(Clone)]
pub struct SqliteReadPool {
    inner: ReadPoolInner,
}

impl std::fmt::Debug for SqliteReadPool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SqliteReadPool").finish()
    }
}

impl SqliteReadPool {
    pub fn spawn_file(path: &str, readers: usize) -> GatewayResult<Self> {
        let count = readers.max(1);
        let mut conns = Vec::with_capacity(count);
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        for _ in 0..count {
            let conn = Connection::open_with_flags(path, flags).map_err(|e| {
                Fault::internal("failed to open read-only sqlite connection")
                    .with_internal(e.to_string())
            })?;
            conn.execute_batch("PRAGMA query_only = ON; PRAGMA busy_timeout = 5000;")
                .map_err(|e| {
                    Fault::internal("failed to configure read-only sqlite connection")
                        .with_internal(e.to_string())
                })?;
            conns.push(conn);
        }

        let (tx, rx) = mpsc::channel::<Task>();
        let shared_rx = Arc::new(Mutex::new(rx));
        for (idx, mut conn) in conns.into_iter().enumerate() {
            let rx_clone = shared_rx.clone();
            thread::Builder::new()
                .name(format!("rrouter-sqlite-ro-{idx}"))
                .spawn(move || loop {
                    let next = {
                        let Ok(guard) = rx_clone.lock() else {
                            break;
                        };
                        guard.recv()
                    };
                    let Ok(job) = next else {
                        break;
                    };
                    job(&mut conn);
                })
                .map_err(|e| {
                    Fault::internal("failed to spawn sqlite reader thread")
                        .with_internal(e.to_string())
                })?;
        }

        Ok(Self {
            inner: ReadPoolInner::Pool(tx),
        })
    }

    pub fn from_worker(worker: SqliteWorker) -> Self {
        Self {
            inner: ReadPoolInner::Shared(worker),
        }
    }

    pub async fn call_async<T, F>(&self, f: F) -> GatewayResult<T>
    where
        T: Send + 'static,
        F: FnOnce(&mut Connection) -> GatewayResult<T> + Send + 'static,
    {
        match &self.inner {
            ReadPoolInner::Shared(w) => w.call_async(f).await,
            ReadPoolInner::Pool(tx) => {
                let (reply_tx, reply_rx) = oneshot::channel();
                let job: Task = Box::new(move |conn| {
                    let _ = reply_tx.send(f(conn));
                });
                tx.send(job)
                    .map_err(|_| Fault::internal("sqlite read pool stopped"))?;
                reply_rx
                    .await
                    .map_err(|_| Fault::internal("sqlite read pool cancelled response"))?
            }
        }
    }

    pub fn call<T, F>(&self, f: F) -> GatewayResult<T>
    where
        T: Send + 'static,
        F: FnOnce(&mut Connection) -> GatewayResult<T> + Send + 'static,
    {
        match &self.inner {
            ReadPoolInner::Shared(w) => w.call(f),
            ReadPoolInner::Pool(tx) => {
                let (reply_tx, reply_rx) = mpsc::sync_channel(1);
                let job: Task = Box::new(move |conn| {
                    let _ = reply_tx.send(f(conn));
                });
                tx.send(job)
                    .map_err(|_| Fault::internal("sqlite read pool stopped"))?;
                reply_rx
                    .recv()
                    .map_err(|_| Fault::internal("sqlite read pool dropped response"))?
            }
        }
    }
}
