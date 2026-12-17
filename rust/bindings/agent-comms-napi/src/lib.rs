//! Pure-Rust Node-API (`napi-rs`) in-process host-plugin bindings for
//! Pi (`ExtensionAPI`) and OpenCode (`AgentCommsPlugin`).
//!
//! Host safety guarantees:
//! - Zero OS signal handlers (`install_shutdown_signal_handlers` is never invoked).
//! - Zero `std::process::exit` or `abort` calls.
//! - Every exported entrypoint catches unexpected panics across the FFI boundary and converts
//!   them into structured `AGENT_COMMS_ERROR::<json>` JavaScript `Error`s.
//! - `ThreadsafeFunction` callbacks are constructed `.weak::<true>()` so they never pin Node/Bun
//!   event loops, and every session owns an isolated multi-thread Tokio runtime that is torn down
//!   cleanly inside [`NativePluginSession::dispose`].

// Localized allowance strictly for `#[napi]` macro-generated FFI glue; zero manual `unsafe`
// blocks are permitted in this crate.
#![allow(unsafe_code)]
#![cfg_attr(
    not(test),
    deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)
)]
#![deny(missing_docs)]

use std::any::Any;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex, OnceLock};
use std::time::Duration;

use agent_comms::OWN_PACKAGE_VERSION;
use agent_comms::bridge_mesh::{
    BridgeFirstContactPort, BridgeHubUrl, BridgeMesh, BridgeMeshOptions, create_bridge_mesh,
    format_mesh_error_line,
};
use agent_comms::cc_peer::{
    DefaultCcPeerFrontHandle, DefaultCcPeerFrontOptions, wire_default_cc_peer_front,
};
use agent_comms::chat_controller::ChatController;
use agent_comms::mesh::{FIRST_CONTACT_PORT, NativeMeshCallbacks};
use agent_comms::std_host::StdHost;
use agent_comms::web::api::{
    DashboardWebServerHandle, DashboardWebServerOptions, create_dashboard_web_server,
};
use agent_comms::web::{PairingOptions, WebServerOptions};
use agent_comms_core::agent_registry::{AgentUpdatePatch, RegisterAgentInput};
use agent_comms_core::bridge::plan_project_room;
use agent_comms_core::bridge_pure::{
    build_action_from_serde_value, extract_streaming_behavior, format_delivery_event,
    is_actionable_event, mcp_tool_input_schema_json,
};
use agent_comms_core::host::PathStyle;
use agent_comms_core::identity_store::IdentitySlot;
use agent_comms_core::tool::CommsContext;
use agent_comms_core::tool_format::WebUrlStatus;
use agent_comms_types::schemas::enumerations;
use agent_comms_types::{AgentStatus, DeliveryEvent, RoomType, StreamingBehavior, Visibility};
use napi::Status;
use napi::bindgen_prelude::{AsyncTask, Env, Function, Task};
use napi::threadsafe_function::{ThreadsafeFunction, ThreadsafeFunctionCallMode};
use napi_derive::napi;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::runtime::Handle;

const ERROR_PREFIX: &str = "AGENT_COMMS_ERROR::";
const RUNTIME_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(2);

type WeakStringCallback = ThreadsafeFunction<String, (), String, Status, false, true, 0>;

#[derive(Serialize)]
struct NapiErrorEnvelope<'a> {
    code: &'a str,
    message: &'a str,
    recoverable: bool,
}

fn napi_err(code: &str, message: &str, recoverable: bool) -> napi::Error {
    let envelope = NapiErrorEnvelope {
        code,
        message,
        recoverable,
    };
    let payload = serde_json::to_string(&envelope).unwrap_or_else(|_| {
        r#"{"code":"NAPI_ERROR_SERIALIZE","message":"failed serializing error envelope","recoverable":false}"#.to_owned()
    });
    napi::Error::from_reason(format!("{ERROR_PREFIX}{payload}"))
}

fn panic_payload_message(payload: Box<dyn Any + Send>) -> String {
    if let Some(s) = payload.downcast_ref::<&'static str>() {
        (*s).to_owned()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "unexpected internal panic inside agent-comms-napi".to_owned()
    }
}

fn guarded<T>(f: impl FnOnce() -> napi::Result<T>) -> napi::Result<T> {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(res) => res,
        Err(payload) => Err(napi_err(
            "INTERNAL_PANIC",
            &panic_payload_message(payload),
            false,
        )),
    }
}

fn guarded_task<T>(f: impl FnOnce() -> napi::Result<T>) -> napi::Result<T> {
    guarded(f)
}

/// Returns the JSON Schema for the `comms` tool along with its canonical `action` list.
///
/// # Errors
///
/// Returns a structured `AGENT_COMMS_ERROR::` error if serialization fails.
#[napi]
pub fn comms_tool_schema_json() -> napi::Result<String> {
    guarded(|| {
        let mut schema = mcp_tool_input_schema_json();
        if let Some(obj) = schema.as_object_mut() {
            obj.remove("$schema");
        }
        let actions: Vec<String> = enumerations()
            .into_iter()
            .find(|(const_name, type_name, _)| {
                *const_name == "TOOL_ACTIONS" || *type_name == "ToolAction"
            })
            .map(|(_, _, members)| members)
            .unwrap_or_default();
        serde_json::to_string(&json!({
            "schema": schema,
            "actions": actions,
        }))
        .map_err(|err| napi_err("SCHEMA_SERIALIZE_ERROR", &err.to_string(), false))
    })
}

/// Deliberately panics inside the FFI panic guard to verify panic-to-JS-`Error` containment.
///
/// # Errors
///
/// Always returns `Err` carrying `code = "INTERNAL_PANIC"`.
#[napi]
#[allow(clippy::panic)]
pub fn trigger_test_panic() -> napi::Result<String> {
    guarded(|| {
        panic!("intentional panic caught at agent-comms-napi FFI boundary");
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StartSessionOptions {
    harness: String,
    cwd: Option<String>,
    agent_name: Option<String>,
    data_dir: Option<String>,
    coordinator_port: Option<u16>,
    hub_url: Option<String>,
    first_contact_port: Option<u16>,
    enable_web_server: Option<bool>,
    enable_cc_peer_front: Option<bool>,
    enable_project_room: Option<bool>,
    enable_gossip_interval: Option<bool>,
    enable_version_check: Option<bool>,
    agent_session_id: Option<String>,
    stream_id: Option<String>,
}

fn default_agent_name(cwd: &str, harness: &str) -> String {
    let base = Path::new(cwd)
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("workspace");
    format!("{base} ({harness})")
}

fn native_path_style() -> PathStyle {
    if cfg!(windows) {
        PathStyle::Windows
    } else {
        PathStyle::Posix
    }
}

fn streaming_label(behavior: Option<StreamingBehavior>) -> Option<&'static str> {
    match behavior {
        Some(StreamingBehavior::Steer) => Some("steer"),
        Some(StreamingBehavior::FollowUp) => Some("followUp"),
        Some(StreamingBehavior::Info) => Some("info"),
        None => None,
    }
}

fn serialize_delivery_payload(target_id: &str, event: &DeliveryEvent) -> String {
    let formatted = format_delivery_event(event);
    let hint = streaming_label(extract_streaming_behavior(event));
    let actionable = is_actionable_event(event);
    json!({
        "targetId": target_id,
        "event": event,
        "formatted": formatted,
        "streamingBehavior": hint,
        "actionable": actionable,
    })
    .to_string()
}

struct SessionInner {
    rt: Option<tokio::runtime::Runtime>,
    mesh: BridgeMesh,
    ctx: CommsContext,
    agent_id: String,
    project_room: Option<String>,
    web_handle: Option<DashboardWebServerHandle>,
    front_handle: Option<DefaultCcPeerFrontHandle>,
}

impl SessionInner {
    fn shutdown_blocking(&mut self) {
        if let Some(rt) = self.rt.take() {
            let web = self.web_handle.take();
            let front = self.front_handle.take();
            let mesh = self.mesh.clone();
            let agent_id = self.agent_id.clone();
            rt.block_on(async move {
                mesh.node.set_web_url_status_provider(None);
                if let Some(handle) = web {
                    handle.close().await;
                }
                if let Some(handle) = front {
                    handle.stop().await;
                }
                mesh.node.set_agent_offline(&agent_id).await;
                mesh.shutdown().await;
            });
            rt.shutdown_timeout(RUNTIME_SHUTDOWN_TIMEOUT);
        }
    }
}

impl Drop for SessionInner {
    fn drop(&mut self) {
        self.shutdown_blocking();
    }
}

/// Async N-API task starting an in-process mesh session.
pub struct StartTask {
    slot_cell: Arc<StdMutex<Option<SessionInner>>>,
    options_json: String,
    on_delivery: Option<WeakStringCallback>,
    on_error: Option<WeakStringCallback>,
}

impl Task for StartTask {
    type Output = String;
    type JsValue = String;

    fn compute(&mut self) -> napi::Result<Self::Output> {
        let options_json = std::mem::take(&mut self.options_json);
        let on_delivery = self.on_delivery.take();
        let on_error = self.on_error.take();
        let slot_cell = Arc::clone(&self.slot_cell);

        guarded_task(|| start_session_blocking(slot_cell, &options_json, on_delivery, on_error))
    }

    fn resolve(&mut self, _env: Env, output: Self::Output) -> napi::Result<Self::JsValue> {
        Ok(output)
    }
}

#[allow(clippy::too_many_lines)]
fn start_session_blocking(
    slot_cell: Arc<StdMutex<Option<SessionInner>>>,
    options_json: &str,
    on_delivery: Option<WeakStringCallback>,
    on_error: Option<WeakStringCallback>,
) -> napi::Result<String> {
    {
        let guard = slot_cell.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_some() {
            return Err(napi_err(
                "ALREADY_STARTED",
                "NativePluginSession is already started",
                false,
            ));
        }
    }

    let opts: StartSessionOptions = serde_json::from_str(options_json)
        .map_err(|err| napi_err("INVALID_OPTIONS", &err.to_string(), false))?;
    if opts.harness.trim().is_empty() {
        return Err(napi_err(
            "INVALID_OPTIONS",
            "options.harness must be a non-empty string",
            false,
        ));
    }

    let cwd = match opts.cwd {
        Some(dir) if !dir.trim().is_empty() => dir,
        _ => std::env::current_dir()
            .map_err(|err| napi_err("CWD_ERROR", &err.to_string(), false))?
            .to_string_lossy()
            .into_owned(),
    };

    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .thread_name("agent-comms-napi")
        .build()
        .map_err(|err| {
            napi_err(
                "RUNTIME_INIT_FAILED",
                &format!("failed creating isolated Tokio runtime: {err}"),
                false,
            )
        })?;

    let host = StdHost::new();
    let mut slot = IdentitySlot::from_env(&host, &opts.harness, &cwd);
    if let Some(ref data_dir) = opts.data_dir {
        slot.data_dir = Some(data_dir.clone());
    }
    if opts.agent_session_id.is_some() {
        slot.agent_session_id = opts.agent_session_id.clone();
    }
    if opts.stream_id.is_some() {
        slot.stream_id = opts.stream_id.clone();
    }

    let hub_url = match opts.hub_url.as_deref() {
        None => BridgeHubUrl::Default,
        Some("disabled") => BridgeHubUrl::Disabled,
        Some(url) => BridgeHubUrl::Custom(url.to_owned()),
    };
    let first_contact_port = match opts.first_contact_port {
        None => BridgeFirstContactPort::Port(FIRST_CONTACT_PORT),
        Some(0) => BridgeFirstContactPort::Disabled,
        Some(port) => BridgeFirstContactPort::Port(port),
    };

    let agent_id_filter: Arc<OnceLock<String>> = Arc::new(OnceLock::new());
    let delivery_cb = on_delivery.map(|tsfn| {
        let filter = Arc::clone(&agent_id_filter);
        Arc::new(move |target_id: &str, event: &DeliveryEvent| {
            if filter.get().is_some_and(|own| own != target_id) {
                return;
            }
            let payload = serialize_delivery_payload(target_id, event);
            let _ = tsfn.call(payload, ThreadsafeFunctionCallMode::NonBlocking);
        }) as agent_comms::mesh::DeliveryCallback
    });
    let error_cb = on_error.map(|tsfn| {
        Arc::new(move |msg: &str| {
            let line = format_mesh_error_line(msg).trim_end().to_owned();
            let _ = tsfn.call(line, ThreadsafeFunctionCallMode::NonBlocking);
        }) as agent_comms::mesh::ErrorCallback
    });
    let error_cb_fn = error_cb.clone();

    let mesh_opts = BridgeMeshOptions {
        coordinator_port: opts.coordinator_port,
        hub_url,
        first_contact_port,
        enable_gossip_interval: opts.enable_gossip_interval.unwrap_or(true),
        presence_stale_after_ms: None,
        presence_readvertise_interval_ms: None,
        enable_version_check: opts.enable_version_check.unwrap_or(true),
        version_fetcher: None,
        current_version: Some(OWN_PACKAGE_VERSION.to_owned()),
        callbacks: NativeMeshCallbacks {
            on_delivery: delivery_cb,
            on_error: error_cb,
            ..NativeMeshCallbacks::default()
        },
    };

    let enable_web_server = opts.enable_web_server.unwrap_or(true);
    let enable_cc_peer_front = opts.enable_cc_peer_front.unwrap_or(true);
    let enable_project_room = opts.enable_project_room.unwrap_or(false);
    let default_name = opts
        .agent_name
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| default_agent_name(&cwd, &opts.harness));

    let init_res: Result<(SessionInner, String), napi::Error> = rt.block_on(async move {
        let mesh = create_bridge_mesh(&slot, mesh_opts)
            .map_err(|err| napi_err("MESH_CREATE_FAILED", &err, true))?;

        let front_handle = if enable_cc_peer_front {
            let mut front_opts = DefaultCcPeerFrontOptions::for_node(&mesh.node);
            front_opts.data_dir = slot.data_dir.clone();
            if let Some(port) = opts.coordinator_port {
                front_opts.coordinator_port = port;
            }
            Some(wire_default_cc_peer_front(&mesh.node, front_opts))
        } else {
            None
        };

        if let Err(err) = mesh.node.init().await {
            if let Some(front) = front_handle {
                front.stop().await;
            }
            mesh.shutdown().await;
            return Err(napi_err("MESH_INIT_FAILED", &err, true));
        }

        let pid = std::process::id();
        let agent_id = if let Some(existing_id) = mesh.node.read_identity(&opts.harness, &cwd) {
            match mesh
                .node
                .update_agent(
                    &existing_id,
                    &AgentUpdatePatch {
                        status: Some(AgentStatus::Active),
                        pid: Some(f64::from(pid)),
                        ..AgentUpdatePatch::default()
                    },
                )
                .await
            {
                Ok(agent) => agent.id,
                Err(_) => match mesh
                    .node
                    .register_agent(&RegisterAgentInput {
                        name: default_name.clone(),
                        harness: opts.harness.clone(),
                        cwd: cwd.clone(),
                        pid: f64::from(pid),
                        visibility: Visibility::Visible,
                        tags: Vec::new(),
                    })
                    .await
                {
                    Ok(agent) => agent.id,
                    Err(err) => {
                        if let Some(front) = front_handle {
                            front.stop().await;
                        }
                        mesh.shutdown().await;
                        return Err(napi_err("REGISTER_FAILED", &err.message, true));
                    }
                },
            }
        } else {
            match mesh
                .node
                .register_agent(&RegisterAgentInput {
                    name: default_name.clone(),
                    harness: opts.harness.clone(),
                    cwd: cwd.clone(),
                    pid: f64::from(pid),
                    visibility: Visibility::Visible,
                    tags: Vec::new(),
                })
                .await
            {
                Ok(agent) => agent.id,
                Err(err) => {
                    if let Some(front) = front_handle {
                        front.stop().await;
                    }
                    mesh.shutdown().await;
                    return Err(napi_err("REGISTER_FAILED", &err.message, true));
                }
            }
        };

        let _ = agent_id_filter.set(agent_id.clone());

        let mut project_room = None;
        if enable_project_room
            && let Ok(plan) = plan_project_room(native_path_style(), &agent_id, &cwd)
        {
            if let Some(existing) = mesh.node.get_room(&plan.room_id) {
                if !existing.members.iter().any(|m| m == &agent_id) {
                    let _ = mesh.node.join_room(&plan.room_id, &agent_id).await;
                }
                project_room = Some(plan.local_name);
            } else if mesh
                .node
                .create_room(
                    &plan.local_name,
                    RoomType::Public,
                    &agent_id,
                    &plan.description,
                )
                .await
                .is_ok()
            {
                project_room = Some(plan.local_name);
            }
        }

        let ctx = CommsContext {
            agent_id: agent_id.clone(),
            harness: opts.harness.clone(),
            cwd: cwd.clone(),
            pid,
        };

        let web_handle = if enable_web_server {
            mesh.node
                .set_web_url_status_provider(Some(Arc::new(|| WebUrlStatus::Pending)));
            let controller = ChatController::from_existing(mesh.node.clone(), ctx.clone());
            let web_opts = DashboardWebServerOptions {
                server: WebServerOptions {
                    port: Some(0),
                    pairing: PairingOptions {
                        dir: slot.data_dir.clone().map(PathBuf::from),
                        ..PairingOptions::default()
                    },
                    enable_beacon: first_contact_port != BridgeFirstContactPort::Disabled,
                    ..WebServerOptions::default()
                },
                controller: Some(controller),
                ..DashboardWebServerOptions::default()
            };
            match create_dashboard_web_server(web_opts).await {
                Ok(handle) => {
                    let url = handle.local_url();
                    mesh.node
                        .set_web_url_status_provider(Some(Arc::new(move || WebUrlStatus::Ready {
                            url: url.clone(),
                        })));
                    Some(handle)
                }
                Err(err) => {
                    mesh.node.set_web_url_status_provider(None);
                    if let Some(ref cb) = error_cb_fn {
                        cb(&format!("dashboard web server disabled: {err}"));
                    }
                    None
                }
            }
        } else {
            None
        };

        let connected = mesh.node.connected();
        let peer_id = mesh.node.peer_id().to_owned();
        let web_port = web_handle.as_ref().map(DashboardWebServerHandle::port);
        let web_url = web_handle.as_ref().map(DashboardWebServerHandle::local_url);
        let info = json!({
            "agentId": agent_id,
            "peerId": peer_id,
            "connected": connected,
            "projectRoom": project_room,
            "webPort": web_port,
            "webUrl": web_url,
        })
        .to_string();

        let inner = SessionInner {
            rt: None,
            mesh,
            ctx,
            agent_id,
            project_room,
            web_handle,
            front_handle,
        };
        Ok((inner, info))
    });

    match init_res {
        Ok((mut inner, info)) => {
            inner.rt = Some(rt);
            let mut guard = slot_cell.lock().unwrap_or_else(|e| e.into_inner());
            *guard = Some(inner);
            Ok(info)
        }
        Err(err) => {
            rt.shutdown_timeout(RUNTIME_SHUTDOWN_TIMEOUT);
            Err(err)
        }
    }
}

/// Async N-API task dispatching a `comms` tool action against the running mesh session.
pub struct ExecuteToolTask {
    handle_and_ctx: Option<(Handle, BridgeMesh, CommsContext)>,
    params_json: String,
}

impl Task for ExecuteToolTask {
    type Output = String;
    type JsValue = String;

    fn compute(&mut self) -> napi::Result<Self::Output> {
        let params_json = std::mem::take(&mut self.params_json);
        let target = self.handle_and_ctx.take();
        guarded_task(|| {
            let Some((rt_handle, mesh, ctx)) = target else {
                return Err(napi_err(
                    "NOT_STARTED",
                    "NativePluginSession is not started or already disposed",
                    false,
                ));
            };
            let raw_val: Value = serde_json::from_str(&params_json)
                .map_err(|err| napi_err("INVALID_JSON", &err.to_string(), false))?;
            let action_name = raw_val
                .get("action")
                .and_then(Value::as_str)
                .map(str::to_owned);
            match build_action_from_serde_value(&raw_val) {
                Ok(action) => {
                    let res = rt_handle.block_on(async move {
                        mesh.node.execute_comms_action(&ctx, action).await
                    });
                    Ok(json!({
                        "content": res.content,
                        "isError": res.is_error,
                        "action": action_name,
                    })
                    .to_string())
                }
                Err(err) => Ok(json!({
                    "content": err.to_string(),
                    "isError": true,
                    "action": action_name,
                })
                .to_string()),
            }
        })
    }

    fn resolve(&mut self, _env: Env, output: Self::Output) -> napi::Result<Self::JsValue> {
        Ok(output)
    }
}

/// Async N-API task draining buffered delivery events for the registered session agent.
pub struct DrainTask {
    handle_and_agent: Option<(Handle, BridgeMesh, String)>,
}

impl Task for DrainTask {
    type Output = String;
    type JsValue = String;

    fn compute(&mut self) -> napi::Result<Self::Output> {
        let target = self.handle_and_agent.take();
        guarded_task(|| {
            let Some((rt_handle, mesh, agent_id)) = target else {
                return Err(napi_err(
                    "NOT_STARTED",
                    "NativePluginSession is not started or already disposed",
                    false,
                ));
            };
            let events =
                rt_handle.block_on(async move { mesh.node.drain_delivery(&agent_id).await });
            let mapped: Vec<Value> = events
                .into_iter()
                .map(|event| {
                    let formatted = format_delivery_event(&event);
                    let hint = streaming_label(extract_streaming_behavior(&event));
                    let actionable = is_actionable_event(&event);
                    json!({
                        "event": event,
                        "formatted": formatted,
                        "streamingBehavior": hint,
                        "actionable": actionable,
                    })
                })
                .collect();
            Ok(Value::Array(mapped).to_string())
        })
    }

    fn resolve(&mut self, _env: Env, output: Self::Output) -> napi::Result<Self::JsValue> {
        Ok(output)
    }
}

/// Async N-API task tearing down the mesh session and its isolated Tokio runtime cleanly.
pub struct DisposeTask {
    inner: Option<SessionInner>,
}

impl Task for DisposeTask {
    type Output = ();
    type JsValue = ();

    fn compute(&mut self) -> napi::Result<Self::Output> {
        let inner = self.inner.take();
        guarded_task(|| {
            if let Some(mut session) = inner {
                session.shutdown_blocking();
            }
            Ok(())
        })
    }

    fn resolve(&mut self, _env: Env, _output: Self::Output) -> napi::Result<Self::JsValue> {
        Ok(())
    }
}

/// In-process host-plugin session owning a mesh runtime, optional embedded dashboard web server,
/// and `cc-peer` front on an isolated Tokio runtime.
#[napi]
pub struct NativePluginSession {
    inner: Arc<StdMutex<Option<SessionInner>>>,
}

#[napi]
impl NativePluginSession {
    /// Creates an unstarted host-plugin session handle.
    #[napi(constructor)]
    #[must_use]
    pub fn new() -> Self {
        Self {
            inner: Arc::new(StdMutex::new(None)),
        }
    }

    /// Starts the in-process mesh session asynchronously.
    ///
    /// # Errors
    ///
    /// Returns a structured `AGENT_COMMS_ERROR::` error if callback binding fails.
    #[napi]
    #[allow(clippy::needless_pass_by_value)]
    pub fn start(
        &self,
        options_json: String,
        on_delivery: Option<Function<String, ()>>,
        on_error: Option<Function<String, ()>>,
    ) -> napi::Result<AsyncTask<StartTask>> {
        guarded(|| {
            let delivery_tsfn = match on_delivery {
                Some(cb) => Some(
                    cb.build_threadsafe_function::<String>()
                        .callee_handled::<false>()
                        .weak::<true>()
                        .build()?,
                ),
                None => None,
            };
            let error_tsfn = match on_error {
                Some(cb) => Some(
                    cb.build_threadsafe_function::<String>()
                        .callee_handled::<false>()
                        .weak::<true>()
                        .build()?,
                ),
                None => None,
            };
            Ok(AsyncTask::new(StartTask {
                slot_cell: Arc::clone(&self.inner),
                options_json,
                on_delivery: delivery_tsfn,
                on_error: error_tsfn,
            }))
        })
    }

    /// Dispatches one JSON-encoded `comms` tool action against the session's mesh node.
    ///
    /// # Errors
    ///
    /// Returns an `AGENT_COMMS_ERROR::` error when the session has not started or has disposed.
    #[napi]
    #[allow(clippy::needless_pass_by_value)]
    pub fn execute_tool(&self, params_json: String) -> napi::Result<AsyncTask<ExecuteToolTask>> {
        guarded(|| {
            let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let handle_and_ctx = guard.as_ref().and_then(|s| {
                s.rt.as_ref()
                    .map(|rt| (rt.handle().clone(), s.mesh.clone(), s.ctx.clone()))
            });
            Ok(AsyncTask::new(ExecuteToolTask {
                handle_and_ctx,
                params_json,
            }))
        })
    }

    /// Drains any pending delivery events queued for this session's agent.
    ///
    /// # Errors
    ///
    /// Returns an `AGENT_COMMS_ERROR::` error if the session mutex guard is poisoned.
    #[napi]
    pub fn drain_deliveries(&self) -> napi::Result<AsyncTask<DrainTask>> {
        guarded(|| {
            let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let handle_and_agent = guard.as_ref().and_then(|s| {
                s.rt.as_ref()
                    .map(|rt| (rt.handle().clone(), s.mesh.clone(), s.agent_id.clone()))
            });
            Ok(AsyncTask::new(DrainTask { handle_and_agent }))
        })
    }

    /// Returns JSON `{ running, port, url, projectRoom }` reflecting the active session.
    ///
    /// # Errors
    ///
    /// Returns an error only on internal serialization failure.
    #[napi]
    pub fn status(&self) -> napi::Result<String> {
        guarded(|| {
            let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            match guard.as_ref() {
                None => Ok(json!({
                    "running": false,
                    "port": null,
                    "url": null,
                    "projectRoom": null,
                })
                .to_string()),
                Some(s) => Ok(json!({
                    "running": s.mesh.node.connected(),
                    "port": s.web_handle.as_ref().map(DashboardWebServerHandle::port),
                    "url": s.web_handle.as_ref().map(DashboardWebServerHandle::local_url),
                    "projectRoom": s.project_room,
                    "agentId": s.agent_id,
                    "peerId": s.mesh.node.peer_id(),
                })
                .to_string()),
            }
        })
    }

    /// Idempotently closes the web server, stops the `cc-peer` front, sets the agent offline,
    /// releases the slot identity lock, and tears down the isolated Tokio runtime.
    ///
    /// # Errors
    ///
    /// Propagates unexpected panic boundaries cleanly as JS `Error`s.
    #[napi]
    pub fn dispose(&self) -> napi::Result<AsyncTask<DisposeTask>> {
        guarded(|| {
            let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner()).take();
            Ok(AsyncTask::new(DisposeTask { inner }))
        })
    }
}

impl Default for NativePluginSession {
    fn default() -> Self {
        Self::new()
    }
}
