/*!
Running blocking work from async code (`tokio` feature)
*/
use crate::errors::*;

/// Run `f` on tokio's blocking thread pool. A panic in `f` resumes on the
/// awaiting task.
pub(crate) async fn run<T, F>(f: F) -> Result<T>
where
    F: FnOnce() -> Result<T> + Send + 'static,
    T: Send + 'static,
{
    match tokio::task::spawn_blocking(f).await {
        Ok(result) => result,
        Err(e) if e.is_panic() => std::panic::resume_unwind(e.into_panic()),
        Err(e) => Err(Error::Io(std::io::Error::other(e))),
    }
}
