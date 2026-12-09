use std::{collections::VecDeque, path::{Path, PathBuf}, sync::{Arc, Mutex}, time::Instant};

use crossbeam_channel::{Receiver, Sender, TryRecvError};
use lsp_server::{Message, RequestId, Response, ResponseError};
use lsp_types::{CompletionItem, CompletionResponse, DocumentSymbolResponse, GotoDefinitionResponse, Hover, Location, LogMessageParams, MessageType, SemanticTokensResult, ShowMessageParams, WorkspaceSymbol, WorkspaceSymbolResponse, notification::{DidChangeConfiguration, DidChangeTextDocument, DidChangeWatchedFiles, DidChangeWorkspaceFolders,
    DidCloseTextDocument, DidCreateFiles, DidDeleteFiles, DidOpenTextDocument, DidRenameFiles, DidSaveTextDocument, LogMessage,
    Notification, ShowMessage}, request::{Completion, DocumentSymbolRequest, GotoDeclaration, GotoDeclarationResponse, GotoDefinition, HoverRequest, References, Request, ResolveCompletionItem, SemanticTokensFullRequest, Shutdown, WorkspaceSymbolRequest, WorkspaceSymbolResolve}};
use serde::{de::DeserializeOwned, Serialize};
use serde_json::Value;
use tracing::{error, info, warn};
use crate::{constants::{DiagnosticSource, MAX_WATCHED_FILES_UPDATES_BEFORE_RESTART}, core::{build_scheduler::BuildScheduler, entry_point::EntryPointMgr, file_mgr::FileMgr, model::ModelMgr, symbols::storage::SymbolTable, tsserver_bridge::TsDiagnostic}, create_session, lsp_types_custom::{ConfigDiagnosticAction, ConfigDiagnosticMessage}};

use crate::{core::{file_mgr::NoqaInfo, odoo::{Odoo, OdooNotification, SyncOdoo}}, server::ServerError, utils::PathSanitizer, S};


pub struct SessionInfo<'a> {
    sender: Sender<Message>,
    receiver: Receiver<Message>,
    sender_to_main: Option<Sender<ThreadMessage>>,
    pub sync_odoo: &'a mut SyncOdoo,
    delayed_process_sender: Option<Sender<DelayedProcessingMessage>>,
    pub noqas_stack: Vec<NoqaInfo>,
    pub current_noqa: NoqaInfo,
}

impl <'a> SessionInfo<'a> {
    pub fn new(sync_odoo: &'a mut SyncOdoo) -> Self {
        let (s, r) = crossbeam_channel::unbounded();
        Self {
            sender: s,
            receiver: r,
            sender_to_main: None,
            sync_odoo,
            delayed_process_sender: None,
            noqas_stack: vec![],
            current_noqa: NoqaInfo::None,
        }
    }

    pub fn log_message(&self, msg_type: MessageType, msg: String) {
        if let Err(e) = self.sender.send(
            Message::Notification(lsp_server::Notification{
                method: LogMessage::METHOD.to_string(),
                params: serde_json::to_value(&LogMessageParams{typ: msg_type, message: msg}).unwrap()
            })
        )
            && !self.sync_odoo.terminate_rebuild.load(std::sync::atomic::Ordering::SeqCst) {
                panic!("Failed to send log_message ({:?}), but server is not shutting down", e);
            }
    }

    /// Clone of the outgoing message channel. Lets a helper emit notifications
    /// without borrowing the whole session — e.g. from a `Drop` impl.
    pub fn clone_sender(&self) -> Sender<Message> {
        self.sender.clone()
    }

    /// Test-only: counts restart notifications and drains out the rest
    pub fn test_drain_restart_notifications(&self) -> usize {
        self.receiver.try_iter()
            .filter(|msg| matches!(msg, Message::Notification(n) if n.method == OdooNotification::RestartNeeded.as_str()))
            .count()
    }

    /// Send a notification to the client using the given method and parameters via the session sender.
    /// Panics if the send fails and the server is not shutting down.
    pub fn send_notification<M: Into<&'static str>, T: Serialize>(&self, method: M, params: T) {
        let method = method.into();
        if let Err(e) = send_notification_via(&self.sender, method, params)
            && !self.sync_odoo.terminate_rebuild.load(std::sync::atomic::Ordering::SeqCst)
        {
                panic!("Failed to send_notification({}), error: {:?}, but server is not shutting down", method, e);
        }
    }

    pub fn show_message(&self, msg_type: MessageType, msg: String) {
        if let Err(e) = self.sender.send(
            Message::Notification(lsp_server::Notification{
                method: ShowMessage::METHOD.to_string(),
                params: serde_json::to_value(&ShowMessageParams{typ: msg_type, message: msg}).unwrap()
            })
        )
            && !self.sync_odoo.terminate_rebuild.load(std::sync::atomic::Ordering::SeqCst) {
                panic!("Failed to send show_message ({:?}), but server is not shutting down", e);
            }
    }

    pub fn send_request<T: Serialize, U: DeserializeOwned>(&self, method: &str, params: T) -> Result<Option<U>, ServerError> {
        let param = serde_json::to_value(params)?;
        if let Err(e) = self.sender.send(Message::Request(lsp_server::Request{
                id: RequestId::from(0), //will be set by Server
                method: S!(method),
                params: param
        })) {
            return Err(ServerError::ServerError(format!("Failed to send request ({:?}) ", e)));
        }
        match self.receiver.recv() {
            Ok(Message::Response(r)) => {
                //We can't check the response ID because it is set by Server. This is the reason Server must check that the id is correct.
                if let Some(resp_error) = r.error {
                    error!("Got error for response of {}: {}", method, resp_error.message);
                    Err(ServerError::ResponseError(resp_error))
                } else {
                    match r.result {
                        Some(res) => {
                            let serialized = serde_json::from_value(res);
                            match serialized {
                                Ok(content) => {Ok(content)},
                                Err(e) => Err(ServerError::Serialization(e))
                            }
                        },
                        None => {Ok(None)},
                    }
                }
            },
            Ok(Message::Request(r)) => {
                if r.method == Shutdown::METHOD {
                    return Err(ServerError::ServerError("Server is shutting down, cancelling request".to_string()));
                }
                Err(ServerError::ServerError("Not a Response.".to_string()))
            }
            Ok(_) => Err(ServerError::ServerError("Not a Response.".to_string())),
            Err(_) => Err(ServerError::ServerError("Server disconnected".to_string())),
        }
    }

    pub fn send_config_diagnostic(&self, action: ConfigDiagnosticAction, messages: &[ConfigDiagnosticMessage]) {
        self.send_notification(OdooNotification::DiagnosticConfig, serde_json::json!({
            "action": action.as_str(),
            "messages": messages
        }));
    }

    /*
    * Request an update of the file in the index.
    * path: path of the file
    * forced_delay: indicate that we want to force a delay
     */
    pub fn request_update_file_index(session: &mut SessionInfo, path: &Path, forced_delay: bool, key_removal_token: &KeyRemovalToken) {
        if forced_delay {
            session.sync_odoo.watched_file_updates += 1;
        }
        if session.sync_odoo.watched_file_updates > MAX_WATCHED_FILES_UPDATES_BEFORE_RESTART {
            let _ = session.delayed_process_sender.as_ref().unwrap().send(DelayedProcessingMessage::RESTART);
            return;
        }
        SyncOdoo::unload_path(session, path, key_removal_token);
        Odoo::on_new_path(session, &path.sanitize_cow(), key_removal_token);
        // queue the symbols invalidated by `on_new_path` before reading the queue size
        BuildScheduler::apply_pending_invalidations(session, key_removal_token);
        if (!forced_delay || session.delayed_process_sender.is_none()) && !session.sync_odoo.need_rebuild
            && BuildScheduler::get_rebuild_queue_size(session) < 10 {
                BuildScheduler::process_rebuilds(session, false, key_removal_token);
                return;
            }
        let _ = session.delayed_process_sender.as_ref().unwrap().send(DelayedProcessingMessage::PROCESS(std::time::Instant::now()));
    }

    pub fn request_delayed_rebuild(&self) {
        if let Some(sender) = &self.delayed_process_sender {
            let _ = sender.send(DelayedProcessingMessage::PROCESS(std::time::Instant::now()));
        }
    }

    pub fn update_delay_thread_delay_duration(&self, delay_ms: u64) {
        if let Some(sender) = &self.delayed_process_sender {
            let _ = sender.send(DelayedProcessingMessage::UPDATE_DELAY(delay_ms));
        }
    }

    /* use it for test or tools, that do not need to connect to the server, and only want a fake session to use SyncOdoo */
    pub fn new_from_custom_channel(sender: Sender<Message>, receiver: Receiver<Message>, sender_to_main: Option<Sender<ThreadMessage>>, sync_odoo: &'a mut SyncOdoo) -> Self {
        Self {
            sender,
            receiver,
            sender_to_main,
            sync_odoo,
            delayed_process_sender: None,
            noqas_stack: vec![],
            current_noqa: NoqaInfo::None,
        }
    }

    /// Only for the CLI main loop (`CliBackend::run`): never call it inside a build.
    pub(crate) fn for_cli(sender: Sender<Message>, receiver: Receiver<Message>, sync_odoo: &'a mut SyncOdoo) -> (Self, KeyRemovalToken) {
        (Self::new_from_custom_channel(sender, receiver, None, sync_odoo), KeyRemovalToken(()))
    }

    pub fn clone_sender_to_main(&self) -> Option<Sender<ThreadMessage>> {
        self.sender_to_main.clone()
    }

    /**
     * Should only be used for tests, when sender is connected to the receiver, to verify messages that has been sent.
     */
    pub fn _consume_message(&self) -> Option<Message> {
        match self.receiver.try_recv() {
            Ok(msg) => Some(msg),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                error!("Session channel disconnected");
                None
            }
        }
    }

    /// Get a immutable reference to the symbol table
    pub fn st(&self) -> &SymbolTable {
        &self.sync_odoo.symbol_table
    }

    /// Get a mutable reference to the symbol table
    pub fn st_mut(&mut self) -> &mut SymbolTable {
        &mut self.sync_odoo.symbol_table
    }

    /// Get a immutable reference to the model manager
    pub fn model_mgr(&self) -> &ModelMgr {
        &self.sync_odoo.model_mgr
    }

    /// Get a mutable reference to the model manager
    pub fn model_mgr_mut(&mut self) -> &mut ModelMgr {
        &mut self.sync_odoo.model_mgr
    }

    pub fn file_mgr(&self) -> &FileMgr {
        &self.sync_odoo.file_mgr
    }

    pub fn file_mgr_mut(&mut self) -> &mut FileMgr {
        &mut self.sync_odoo.file_mgr
    }

    pub fn ep_mgr(&self) -> &EntryPointMgr {
        &self.sync_odoo.entry_point_mgr
    }

    pub fn ep_mgr_mut(&mut self) -> &mut EntryPointMgr {
        &mut self.sync_odoo.entry_point_mgr
    }

}

/// Send a notification to the client using the given method and parameters via the provided sender.
pub fn send_notification_via<T: Serialize>(sender: &Sender<Message>, method: &str, params: T) -> Result<(), Box<dyn std::error::Error>> {
    let param = serde_json::to_value(params);
    let Ok(param) = param else {
        error!("Unable to serialize parameters for method {}", method);
        return Err(Box::<dyn std::error::Error>::from(format!("Unable to serialize parameters for method {}", method)));
    };
    sender.send(
        Message::Notification(lsp_server::Notification{
            method: method.to_string(),
            params: param
        }
    )).map_err(Box::<dyn std::error::Error>::from)
}

fn to_value<T: Serialize + std::fmt::Debug>(result: Result<Option<T>, ResponseError>) -> (Option<Value>, Option<ResponseError>) {
    let value = match &result {
        Ok(Some(r)) => Some(serde_json::json!(r)),
        Ok(None) => Some(serde_json::Value::Null),
        Err(_) => None
    };
    let error = result.err();
    (value, error)
}

fn to_value_not_null<T: Serialize + std::fmt::Debug>(result: Result<T, ResponseError>) -> (Option<Value>, Option<ResponseError>) {
    let value = match &result {
        Ok(r) => Some(serde_json::json!(r)),
        Err(_) => None
    };
    let error = result.err();
    (value, error)
}

#[derive(Debug)]
pub struct UpdateFileIndexData {
    pub path: PathBuf,
    pub time: Instant,
    pub forced_delay: bool,
}

pub struct TsServerDiagnostics {
    pub file: String,
    pub diagnostic_level: DiagnosticSource,
    pub diagnostics: Vec<TsDiagnostic>,
}

pub enum ThreadMessage {
    LSPMessage(Message),
    TsServerDiagnostics(TsServerDiagnostics),
}

#[allow(non_camel_case_types)]
#[derive(Debug)]
pub enum DelayedProcessingMessage {
    PROCESS(Instant), //Process rebuilds after delay
    RESTART, //Ask to restart server when no busy or git locked
    UPDATE_DELAY(u64), //update the delay time
    EXIT, //exit the thread
}

fn restart_server(sync_odoo: &Arc<Mutex<SyncOdoo>>, sender_session: &Sender<Message>, receiver_session: &Receiver<Message>, delayed_process_sender: &Sender<DelayedProcessingMessage>) {
    let message = "Too many requests, possible change of branch, restarting Odoo LS";
    info!(message);
    {
        let session = SessionInfo{
            sender: sender_session.clone(),
            receiver: receiver_session.clone(),
            sender_to_main: None,
            sync_odoo: &mut sync_odoo.lock().unwrap_or_else(|e| {
                if sync_odoo.is_poisoned() && e.get_ref().terminate_rebuild.load(std::sync::atomic::Ordering::SeqCst) {
                    e.into_inner()
                } else {
                    panic!("sync_odoo lock poisoned: {}", e)
                }
            }),
            delayed_process_sender: Some(delayed_process_sender.clone()),
            noqas_stack: vec![],
            current_noqa: NoqaInfo::None,
        };
        session.send_notification(OdooNotification::RestartNeeded, ());
    }
}

fn notify_git_lock(sync_odoo: &Arc<Mutex<SyncOdoo>>, sender_session: &Sender<Message>, receiver_session: &Receiver<Message>, delayed_process_sender: &Sender<DelayedProcessingMessage>, status: &str) {
    {
        let session = SessionInfo{
            sender: sender_session.clone(),
            receiver: receiver_session.clone(),
            sender_to_main: None,
            sync_odoo: &mut sync_odoo.lock().unwrap(),
            delayed_process_sender: Some(delayed_process_sender.clone()),
            noqas_stack: vec![],
            current_noqa: NoqaInfo::None,
        };
        error!("Git index lock detected, notifying client: {}", status);
        session.send_notification(OdooNotification::LoadingStatusUpdate, status);
    }
}

pub fn delayed_changes_process_thread(sender_session: Sender<Message>, receiver_session: Receiver<Message>, receiver: Receiver<DelayedProcessingMessage>, sync_odoo: Arc<Mutex<SyncOdoo>>, delayed_process_sender: Sender<DelayedProcessingMessage>) {
    const MAX_DELAY: u64 = 15000;
    const MIN_DELAY: u64 = 1000;
    let mut config_delay = std::time::Duration::from_millis(sync_odoo.lock().unwrap().config.auto_refresh_delay().clamp(MIN_DELAY, MAX_DELAY));
    let mut to_wait = config_delay;
    let mut got_process = false;
    let mut waiting_restart = false;
    loop {
        let msg = receiver.recv_timeout(to_wait);
        // Check if immediate reaction is needed, else add the message to the list
        match msg {
            Ok(DelayedProcessingMessage::RESTART) => {
                let main_entry_path = sync_odoo.lock().unwrap().config.odoo_path().as_ref().cloned(); //avoid keeping lock
                if let Some(main_entry_path) = main_entry_path {
                    let index_lock_path = Path::new(&main_entry_path).join(".git").join("index.lock");
                    let mut notified = false;
                    while index_lock_path.exists(){
                        if !notified {
                            notify_git_lock(&sync_odoo, &sender_session, &receiver_session, &delayed_process_sender, "git_locked");
                            notified = true;
                        }
                        std::thread::sleep(std::time::Duration::from_secs(1));
                    }
                    if notified {
                        notify_git_lock(&sync_odoo, &sender_session, &receiver_session, &delayed_process_sender, "stop");
                    }
                }
                if !waiting_restart {
                    waiting_restart = true;
                    restart_server(&sync_odoo, &sender_session, &receiver_session, &delayed_process_sender);
                }
                continue;
            }
            Ok(DelayedProcessingMessage::PROCESS(p)) => {
                got_process = true;
                to_wait = p + config_delay - std::time::Instant::now();
                continue;
            }
            Ok(DelayedProcessingMessage::UPDATE_DELAY(d)) => {
                config_delay = std::time::Duration::from_millis(d.clamp(MIN_DELAY, MAX_DELAY));
                to_wait = config_delay;
                continue;
            }
            Ok(DelayedProcessingMessage::EXIT) => {
                return;
            }
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
                // inactivity timeout, process messages
                to_wait = config_delay; //reset timer, as maybe a previous process call set it to 0
            },
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => {
                error!("Delayed processing channel disconnected, exiting thread");
                return;
            },
        }
        if waiting_restart {
            continue;
        }
        if got_process{
            got_process = false;
            let mut session = SessionInfo{
                sender: sender_session.clone(),
                receiver: receiver_session.clone(),
                sender_to_main: None,
                sync_odoo: &mut sync_odoo.lock().unwrap(),
                delayed_process_sender: Some(delayed_process_sender.clone()),
                noqas_stack: vec![],
                current_noqa: NoqaInfo::None,
            };
            info!("Processing delayed file changes...");
            BuildScheduler::process_rebuilds(&mut session, false, &KeyRemovalToken(()));
        }
    }
}

pub fn message_processor_thread_main(sync_odoo: Arc<Mutex<SyncOdoo>>,
    generic_receiver_to_main: Receiver<ThreadMessage>,
    generic_sender_to_main: Sender<ThreadMessage>,
    sender_to_s: Sender<Message>,
    receiver_to_s: Receiver<Message>,
    delayed_process_sender: Sender<DelayedProcessingMessage>,
    running_request_ids: Arc<Mutex<Vec<RequestId>>>)
{
    let mut buffer = VecDeque::new();
    loop {
        // Drain all available messages into buffer
        loop {
            let maybe_msg = generic_receiver_to_main.try_recv();
            match maybe_msg {
                Ok(msg) => {
                    // Check for shutdown
                    if matches!(&msg, ThreadMessage::LSPMessage(Message::Notification(n)) if n.method.as_str() == Shutdown::METHOD) {
                        warn!("Main thread - got shutdown.");
                        return;
                    }
                    buffer.push_back(msg);
                },
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    error!("Generic channel disconnected, exiting thread");
                    return;
                }
            }
        }
        // If buffer is empty, block for next message so we do not busy wait
        if buffer.is_empty() {
            match generic_receiver_to_main.recv() {
                Ok(msg) => {
                    // Check for shutdown
                    if matches!(&msg, ThreadMessage::LSPMessage(Message::Notification(n)) if n.method.as_str() == Shutdown::METHOD) {
                        warn!("Main thread - got shutdown.");
                        return;
                    }
                    buffer.push_back(msg);
                },
                Err(_) => {
                    error!("Got an RecvError, exiting thread");
                    break;
                }
            }
        }
        // Process buffered messages
        if let Some(msg) = buffer.pop_front() {
            match msg {
                ThreadMessage::LSPMessage(Message::Request(r)) => {
                    sync_odoo.lock().unwrap().current_request_id = Some(r.id.clone());
                    let (value, error) = match r.method.as_str() {
                        HoverRequest::METHOD => {
                            let (mut session, key_removal_token) = create_session!(sender_to_s, receiver_to_s, Some(generic_sender_to_main.clone()), sync_odoo, delayed_process_sender);
                            BuildScheduler::process_rebuilds(&mut session, true, &key_removal_token);
                            to_value::<Hover>(Odoo::handle_hover(&mut session, serde_json::from_value(r.params).unwrap(), &key_removal_token))
                        },
                        GotoDefinition::METHOD => {
                            let (mut session, key_removal_token) = create_session!(sender_to_s, receiver_to_s, Some(generic_sender_to_main.clone()), sync_odoo, delayed_process_sender);
                            BuildScheduler::process_rebuilds(&mut session, true, &key_removal_token);
                            to_value::<GotoDefinitionResponse>(Odoo::handle_goto_definition(&mut session, serde_json::from_value(r.params).unwrap(), &key_removal_token))
                        },
                        GotoDeclaration::METHOD => {
                            let (mut session, key_removal_token) = create_session!(sender_to_s, receiver_to_s, Some(generic_sender_to_main.clone()), sync_odoo, delayed_process_sender);
                            BuildScheduler::process_rebuilds(&mut session, true, &key_removal_token);
                            to_value::<GotoDeclarationResponse>(Odoo::handle_goto_declaration(&mut session, serde_json::from_value(r.params).unwrap(), &key_removal_token))
                        },
                        References::METHOD => {
                            let (mut session, key_removal_token) = create_session!(sender_to_s, receiver_to_s, Some(generic_sender_to_main.clone()), sync_odoo, delayed_process_sender);
                            BuildScheduler::process_rebuilds(&mut session, true, &key_removal_token);
                            to_value::<Vec<Location>>(Odoo::handle_references(&mut session, serde_json::from_value(r.params).unwrap(), &key_removal_token))
                        },
                        DocumentSymbolRequest::METHOD => {
                            let (mut session, _) = create_session!(sender_to_s, receiver_to_s, Some(generic_sender_to_main.clone()), sync_odoo, delayed_process_sender);
                            to_value::<DocumentSymbolResponse>(Odoo::handle_document_symbols(&mut session, serde_json::from_value(r.params).unwrap()))
                        },
                        WorkspaceSymbolRequest::METHOD => {
                            let (mut session, _) = create_session!(sender_to_s, receiver_to_s, Some(generic_sender_to_main.clone()), sync_odoo, delayed_process_sender);
                            to_value::<WorkspaceSymbolResponse>(Odoo::handle_workspace_symbols(&mut session, serde_json::from_value(r.params).unwrap()))
                        },
                        WorkspaceSymbolResolve::METHOD => {
                            let (mut session, _) = create_session!(sender_to_s, receiver_to_s, Some(generic_sender_to_main.clone()), sync_odoo, delayed_process_sender);
                            to_value_not_null::<WorkspaceSymbol>(Odoo::handle_workspace_symbols_resolve(&mut session, serde_json::from_value(r.params).unwrap()))
                        },
                        Completion::METHOD => {
                            let (mut session, key_removal_token) = create_session!(sender_to_s, receiver_to_s, Some(generic_sender_to_main.clone()), sync_odoo, delayed_process_sender);
                            BuildScheduler::process_rebuilds(&mut session, true, &key_removal_token);
                            to_value::<CompletionResponse>(Odoo::handle_autocomplete(&mut session, serde_json::from_value(r.params).unwrap(), &key_removal_token))
                        },
                        ResolveCompletionItem::METHOD => {
                            // No rebuild: resolving only re-queries tsserver about an item it
                            // already handed us, and the client is blocked on the answer.
                            let (mut session, _) = create_session!(sender_to_s, receiver_to_s, Some(generic_sender_to_main.clone()), sync_odoo, delayed_process_sender);
                            to_value_not_null::<CompletionItem>(Odoo::handle_completion_resolve(&mut session, serde_json::from_value(r.params).unwrap()))
                        },
                        SemanticTokensFullRequest::METHOD => {
                            let (mut session, key_removal_token) = create_session!(sender_to_s, receiver_to_s, Some(generic_sender_to_main.clone()), sync_odoo, delayed_process_sender);
                            BuildScheduler::process_rebuilds(&mut session, true, &key_removal_token);
                            to_value::<SemanticTokensResult>(Odoo::handle_semantic_tokens(&mut session, serde_json::from_value(r.params).unwrap(), &key_removal_token))
                        },
                        _ => {error!("Request not handled by main thread: {}", r.method); (None, Some(ResponseError{
                            code: 1,
                            message: S!("Request not handled by the server"),
                            data: None
                        }))}
                    };
                    sync_odoo.lock().unwrap().current_request_id = None;
                    running_request_ids.lock().unwrap().retain(|id| id != &r.id);
                    sender_to_s.send(Message::Response(Response { id: r.id, result: value, error })).unwrap();
                },
                ThreadMessage::LSPMessage(Message::Notification(n)) => {
                    match n.method.as_str() {
                        DidOpenTextDocument::METHOD => {
                            let (mut session, key_removal_token) = create_session!(sender_to_s, receiver_to_s, Some(generic_sender_to_main.clone()), sync_odoo, delayed_process_sender);
                            BuildScheduler::process_rebuilds(&mut session, true, &key_removal_token);
                            Odoo::handle_did_open(&mut session, serde_json::from_value(n.params).unwrap(), &key_removal_token);
                        }
                        DidChangeConfiguration::METHOD => {
                            let (mut session, _) = create_session!(sender_to_s, receiver_to_s, Some(generic_sender_to_main.clone()), sync_odoo, delayed_process_sender);
                            Odoo::handle_did_change_configuration(&mut session, serde_json::from_value(n.params).unwrap())
                        }
                        DidChangeWorkspaceFolders::METHOD => {
                            let (mut session, _) = create_session!(sender_to_s, receiver_to_s, Some(generic_sender_to_main.clone()), sync_odoo, delayed_process_sender);
                            Odoo::handle_did_change_workspace_folders(&mut session, serde_json::from_value(n.params).unwrap())
                        }
                        DidChangeTextDocument::METHOD => {
                            let (mut session, key_removal_token) = create_session!(sender_to_s, receiver_to_s, Some(generic_sender_to_main.clone()), sync_odoo, delayed_process_sender);
                            Odoo::handle_did_change(&mut session, serde_json::from_value(n.params).unwrap(), &key_removal_token);
                        }
                        DidCloseTextDocument::METHOD => {
                            let (mut session, key_removal_token) = create_session!(sender_to_s, receiver_to_s, Some(generic_sender_to_main.clone()), sync_odoo, delayed_process_sender);
                            Odoo::handle_did_close(&mut session, serde_json::from_value(n.params).unwrap(), &key_removal_token);
                        }
                        DidSaveTextDocument::METHOD => {
                            let (mut session, key_removal_token) = create_session!(sender_to_s, receiver_to_s, Some(generic_sender_to_main.clone()), sync_odoo, delayed_process_sender);
                            BuildScheduler::process_rebuilds(&mut session, false, &key_removal_token);
                            Odoo::handle_did_save(&mut session, serde_json::from_value(n.params).unwrap(), &key_removal_token);
                        }
                        DidRenameFiles::METHOD => {
                            let (mut session, key_removal_token) = create_session!(sender_to_s, receiver_to_s, Some(generic_sender_to_main.clone()), sync_odoo, delayed_process_sender);
                            BuildScheduler::process_rebuilds(&mut session, true, &key_removal_token);
                            Odoo::handle_did_rename(&mut session, serde_json::from_value(n.params).unwrap(), &key_removal_token);
                        }
                        DidCreateFiles::METHOD => {
                            let (mut session, key_removal_token) = create_session!(sender_to_s, receiver_to_s, Some(generic_sender_to_main.clone()), sync_odoo, delayed_process_sender);
                            BuildScheduler::process_rebuilds(&mut session, true, &key_removal_token);
                            Odoo::handle_did_create(&mut session, serde_json::from_value(n.params).unwrap(), &key_removal_token);
                        }
                        DidDeleteFiles::METHOD => {
                            let (mut session, key_removal_token) = create_session!(sender_to_s, receiver_to_s, Some(generic_sender_to_main.clone()), sync_odoo, delayed_process_sender);
                            BuildScheduler::process_rebuilds(&mut session, true, &key_removal_token);
                            Odoo::handle_did_delete(&mut session, serde_json::from_value(n.params).unwrap(), &key_removal_token);
                        }
                        DidChangeWatchedFiles::METHOD => {
                            let (mut session, key_removal_token) = create_session!(sender_to_s, receiver_to_s, Some(generic_sender_to_main.clone()), sync_odoo, delayed_process_sender);
                            BuildScheduler::process_rebuilds(&mut session, true, &key_removal_token);
                            Odoo::handle_did_change_watched_files(&mut session, serde_json::from_value(n.params).unwrap(), &key_removal_token);
                        }
                        "custom/server/register_capabilities" => {
                            let (mut session, _) = create_session!(sender_to_s, receiver_to_s, Some(generic_sender_to_main.clone()), sync_odoo, delayed_process_sender);
                            Odoo::register_capabilities(&mut session);
                        }
                        "custom/server/init" => {
                            let (mut session, key_removal_token) = create_session!(sender_to_s, receiver_to_s, Some(generic_sender_to_main.clone()), sync_odoo, delayed_process_sender);
                            Odoo::init(&mut session, &key_removal_token);
                        }
                        Shutdown::METHOD => { warn!("Main thread - got shutdown."); return;} // should be already caught
                        _ => {error!("Notification not handled by main thread: {}", n.method)}
                    }
                },
                ThreadMessage::LSPMessage(Message::Response(_)) => {
                    error!("Error: Responses should not arrives in generic channel. Exiting thread");
                    return;
                }
                ThreadMessage::TsServerDiagnostics(msg) => {
                    let (mut session, _) = create_session!(sender_to_s, receiver_to_s, Some(generic_sender_to_main.clone()), sync_odoo, delayed_process_sender);
                    Odoo::handle_tsserver_new_diagnostics(&mut session, msg);
                },
            }
        }
    }
}

#[macro_export]
macro_rules! create_session {
    ($sender:expr, $receiver:expr, $sender_to_main:expr, $sync_odoo:expr, $delayed_sender:expr) => {{
        (SessionInfo {
            sender: $sender.clone(),
            receiver: $receiver.clone(),
            sender_to_main: $sender_to_main,
            sync_odoo: &mut $sync_odoo.lock().unwrap(),
            delayed_process_sender: Some($delayed_sender.clone()),
            noqas_stack: vec![],
            current_noqa: NoqaInfo::None,
        }, KeyRemovalToken(()))
    }};
}

// The private field means only this module can create it; `for_tests` is the gated exception.
/// "Why does this exist?", you may ask.
/// This enables the compiler to prevent you (human or agent) from calling (directly or not)
/// `SymbolTable::remove` from a point where it is not safe.
/// Most of the code relies on the assumption that symbol keys are strong, and
/// so we can safely index the symbol table (e.g. `symbol_table[some_key]`).
/// Removing keys breaks this assumption.
/// So this token helps us keep track of which function calls might remove (and invalidate) keys.
/// Some functions (in particular the ones that build symbols) **cannot** receive this token.
/// As such, they won't be able to remove keys mid-build.
pub struct KeyRemovalToken(());

// only available for unit-tests and test binaries
#[cfg(any(test, feature="test-utils"))]
impl KeyRemovalToken {
    pub fn for_tests() -> Self {
        KeyRemovalToken(())
    }
}
