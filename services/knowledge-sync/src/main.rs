//! 独立同步中继。管理操作只走本机 CLI，HTTP 只接受配对及已授权设备的增量交换。
mod protocol;
mod store;

use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::post,
};
use protocol::{Pair, Request, alias};
use rusqlite::Connection;
use serde_json::Value;
use std::{env, path::PathBuf, process::ExitCode, sync::Arc};
use store::Error;
use tokio::{net::TcpListener, sync::Semaphore};

impl IntoResponse for Error {
    fn into_response(self) -> Response {
        match self {
            Error::Unauthorized => StatusCode::UNAUTHORIZED,
            Error::Invalid => StatusCode::BAD_REQUEST,
            Error::Conflict => StatusCode::CONFLICT,
            Error::Unavailable => StatusCode::SERVICE_UNAVAILABLE,
        }
        .into_response()
    }
}

#[derive(Clone)]
struct Service {
    db: PathBuf,
    slots: Arc<Semaphore>,
}

impl Service {
    async fn execute(
        self,
        task: impl FnOnce(&mut Connection) -> Result<Value, Error> + Send + 'static,
    ) -> Result<Response, Error> {
        let permit = self
            .slots
            .try_acquire_owned()
            .map_err(|_| Error::Unavailable)?;
        let data = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            task(&mut store::open(&self.db)?)
        })
        .await
        .map_err(|_| Error::Unavailable)??;
        Ok(([(header::CACHE_CONTROL, "no-store")], Json(data)).into_response())
    }
}

fn payload<T>(json: Result<Json<T>, JsonRejection>) -> Result<T, StatusCode> {
    json.map(|Json(item)| item).map_err(|error| {
        if error.status() == StatusCode::PAYLOAD_TOO_LARGE {
            StatusCode::PAYLOAD_TOO_LARGE
        } else {
            StatusCode::BAD_REQUEST
        }
    })
}

async fn pair(State(service): State<Service>, json: Result<Json<Pair>, JsonRejection>) -> Response {
    let request = match payload(json) {
        Ok(req) => req,
        Err(status) => return status.into_response(),
    };
    if request.code.len() != 43 {
        return Error::Unauthorized.into_response();
    }
    service
        .execute(move |db| store::pair(db, &request.code))
        .await
        .into_response()
}

async fn sync(
    State(service): State<Service>,
    headers: HeaderMap,
    json: Result<Json<Request>, JsonRejection>,
) -> Response {
    let mut auth = headers.get_all(header::AUTHORIZATION).iter();
    let Some(token) = auth
        .next()
        .and_then(|h| h.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
    else {
        return Error::Unauthorized.into_response();
    };
    if auth.next().is_some() || token.len() != 43 {
        return Error::Unauthorized.into_response();
    }
    let request = match payload(json) {
        Ok(req) => req,
        Err(status) => return status.into_response(),
    };
    let token = token.to_owned();
    service
        .execute(move |db| store::sync(db, &token, request))
        .await
        .into_response()
}

fn router(db: PathBuf) -> Router {
    Router::new()
        .route("/v1/pair", post(pair).layer(DefaultBodyLimit::max(1024)))
        .route(
            "/v1/sync",
            post(sync).layer(DefaultBodyLimit::max(512 * 1024)),
        )
        .with_state(Service {
            db,
            slots: Arc::new(Semaphore::new(8)),
        })
}

async fn command() -> Result<(), Error> {
    let path: PathBuf = env::var_os("DOGO_SYNC_DB").ok_or(Error::Invalid)?.into();
    if !path.is_absolute() || path.is_symlink() {
        return Err(Error::Invalid);
    }
    let mut db = store::open(&path)?;
    store::init(&db)?;
    let args: Vec<_> = env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("serve") if args.len() == 1 => {
            drop(db);
            let listener = TcpListener::bind("127.0.0.1:17864")
                .await
                .map_err(|_| Error::Unavailable)?;
            axum::serve(listener, router(path))
                .with_graceful_shutdown(async {
                    if let Ok(mut term) =
                        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
                    {
                        tokio::select! {_ = term.recv()=>(), _ = tokio::signal::ctrl_c()=>()}
                    }
                })
                .await
                .map_err(|_| Error::Unavailable)?;
        }
        Some("pair-code")
            if args.len() == 3
                && alias(&args[1])
                && !args[2].trim().is_empty()
                && args[2].chars().count() <= 64
                && !args[2].chars().any(char::is_control) =>
        {
            println!("{}", store::pair_code(&db, &args[1], &args[2])?);
        }
        Some("devices") if args.len() == 2 && alias(&args[1]) => {
            println!("{}", store::devices(&db, &args[1])?);
        }
        Some("revoke") if args.len() == 2 => store::revoke(&db, &args[1])?,
        Some("purge") if args.len() == 2 && alias(&args[1]) => store::purge(&mut db, &args[1])?,
        _ => return Err(Error::Invalid),
    }
    Ok(())
}

fn main() -> ExitCode {
    // SAFETY: 单线程进程启动阶段，创建运行时和 SQLite 文件之前收紧权限。
    unsafe { libc::umask(0o077) };
    let run = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build();
    match run
        .map_err(|_| Error::Unavailable)
        .and_then(|rt| rt.block_on(command()))
    {
        Ok(()) => ExitCode::SUCCESS,
        Err(Error::Invalid) => {
            eprintln!(
                "Set DOGO_SYNC_DB to an absolute path. Usage: dogo-sync serve | pair-code VAULT LABEL | devices VAULT | revoke DEVICE_ID | purge VAULT"
            );
            ExitCode::FAILURE
        }
        Err(_) => {
            eprintln!("dogo-sync unavailable. Check database permissions and loopback listener.");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests;
