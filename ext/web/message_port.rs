// Copyright 2018-2026 the Deno authors. MIT license.

use std::borrow::Cow;
use std::cell::RefCell;
use std::future::poll_fn;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;

use deno_core::CancelFuture;
use deno_core::CancelHandle;
use deno_core::DetachedBuffer;
use deno_core::JsBuffer;
use deno_core::OpState;
use deno_core::RcRef;
use deno_core::Resource;
use deno_core::ResourceId;
use deno_core::TransferredResource;
use deno_core::op2;
use deno_error::JsErrorBox;
use serde::Deserialize;
use serde::Serialize;
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::mpsc::error::TryRecvError;
use tokio::sync::mpsc::unbounded_channel;

#[derive(Debug, thiserror::Error, deno_error::JsError)]
pub enum MessagePortError {
  #[class(type)]
  #[error("Invalid message port transfer")]
  InvalidTransfer,
  #[class(type)]
  #[error("Message port is not ready for transfer")]
  NotReady,
  #[class(type)]
  #[error("Can not transfer self message port")]
  TransferSelf,
  #[class(inherit)]
  #[error(transparent)]
  Canceled(#[from] deno_core::Canceled),
  #[class(inherit)]
  #[error(transparent)]
  Resource(deno_core::error::ResourceError),
  #[class(inherit)]
  #[error(transparent)]
  Generic(JsErrorBox),
}

pub enum Transferable {
  Resource(String, Box<dyn TransferredResource>),
  MultiResource(String, Vec<Box<dyn TransferredResource>>),
  ArrayBuffer(u32),
}

type MessagePortMessage = (DetachedBuffer, Vec<Transferable>);

/// Messages posted to any MessagePort in this process and not yet received.
/// A parent isolate cannot see a transferred port's queue, so idle exit
/// consults this process-wide count.
static QUEUED_MESSAGE_PORT_MESSAGES: AtomicUsize = AtomicUsize::new(0);

pub fn queued_message_port_messages() -> usize {
  QUEUED_MESSAGE_PORT_MESSAGES.load(Ordering::SeqCst)
}

fn note_message_port_queued() {
  QUEUED_MESSAGE_PORT_MESSAGES.fetch_add(1, Ordering::SeqCst);
}

fn note_message_port_received() {
  QUEUED_MESSAGE_PORT_MESSAGES.fetch_sub(1, Ordering::SeqCst);
}

/// Decrements `counter` unless Drop already cleared it to 0.
/// Returns true when this call performed the decrement.
fn rollback_queued_if_open(counter: &AtomicUsize) -> bool {
  loop {
    let current = counter.load(Ordering::SeqCst);
    if current == 0 {
      return false;
    }
    if counter
      .compare_exchange(
        current,
        current - 1,
        Ordering::SeqCst,
        Ordering::SeqCst,
      )
      .is_ok()
    {
      return true;
    }
  }
}

pub struct MessagePort {
  pub rx: RefCell<UnboundedReceiver<MessagePortMessage>>,
  pub tx: RefCell<Option<UnboundedSender<MessagePortMessage>>>,
  /// Messages queued for this port and not yet received.
  inbound_queued: Arc<AtomicUsize>,
  /// Messages queued for the entangled peer and not yet received.
  peer_inbound_queued: Arc<AtomicUsize>,
}

impl MessagePort {
  pub fn send(
    &self,
    state: &mut OpState,
    data: JsMessageData,
  ) -> Result<(), MessagePortError> {
    let transferables = if data.transferables.is_empty() {
      vec![]
    } else {
      deserialize_js_transferables(state, data.transferables)?
    };

    // Swallow the failed to send error. It means the channel was disentangled,
    // but not cleaned up.
    self.send_parts(data.data, transferables);

    Ok(())
  }

  /// Fast-path send used by raw postMessage ops. Keeps the peer queue count
  /// in sync with the channel.
  pub fn send_raw(&self, data: DetachedBuffer) {
    self.send_parts(data, vec![]);
  }

  fn send_parts(&self, data: DetachedBuffer, transferables: Vec<Transferable>) {
    if let Some(tx) = &*self.tx.borrow() {
      // Count before send so the peer cannot receive the message while the
      // queue still looks empty.
      self.peer_inbound_queued.fetch_add(1, Ordering::SeqCst);
      note_message_port_queued();
      if tx.send((data, transferables)).is_err() {
        // Drop closes the inbound receiver, then swaps the peer inbound
        // count to 0 and subtracts leftover. If that swap already included
        // this increment, rolling back would wrap the process-wide counter.
        if rollback_queued_if_open(&self.peer_inbound_queued) {
          note_message_port_received();
        }
      }
    }
  }

  fn note_received(&self) {
    self.inbound_queued.fetch_sub(1, Ordering::SeqCst);
    note_message_port_received();
  }

  pub async fn recv(
    &self,
    state: Rc<RefCell<OpState>>,
  ) -> Result<Option<RecvMessageData>, MessagePortError> {
    let rx = &self.rx;

    let maybe_data = poll_fn(|cx| {
      let mut rx = rx.borrow_mut();
      rx.poll_recv(cx)
    })
    .await;

    if let Some((data, transferables)) = maybe_data {
      self.note_received();
      // Fast path: no transferables -> hand the buffer to JS directly.
      if transferables.is_empty() {
        return Ok(Some(RecvMessageData::Raw(data)));
      }
      let js_transferables =
        serialize_transferables(&mut state.borrow_mut(), transferables);
      return Ok(Some(RecvMessageData::Full(JsMessageData {
        data,
        transferables: js_transferables,
      })));
    }
    Ok(None)
  }

  /// Returns true when a message is already queued for this port.
  pub fn has_queued_message(&self) -> bool {
    self.inbound_queued.load(Ordering::SeqCst) > 0
      || !self.rx.borrow().is_empty()
  }

  /// Returns true when a message is already queued for the entangled peer.
  /// The parent uses this to see a message it just posted to a worker before
  /// that worker has republished its idle state.
  pub fn has_peer_queued_message(&self) -> bool {
    self.peer_inbound_queued.load(Ordering::SeqCst) > 0
  }

  /// Try to receive a message synchronously without blocking.
  /// Returns `Ok(None)` if no message is available or the channel is closed.
  ///
  /// Unlike the async `recv`, this keeps returning the full `JsMessageData`
  /// object: the sync path is the batch-drain used by fire-and-forget floods,
  /// which is not latency-bound and showed no benefit from the raw fast path.
  pub fn try_recv_sync(
    &self,
    state: &mut OpState,
  ) -> Result<Option<JsMessageData>, MessagePortError> {
    let mut rx = self.rx.borrow_mut();
    match rx.try_recv() {
      Ok((data, transferables)) => {
        self.note_received();
        let js_transferables = if transferables.is_empty() {
          vec![]
        } else {
          serialize_transferables(state, transferables)
        };
        Ok(Some(JsMessageData {
          data,
          transferables: js_transferables,
        }))
      }
      Err(TryRecvError::Empty) => Ok(None),
      Err(TryRecvError::Disconnected) => Ok(None),
    }
  }

  /// This forcefully disconnects the message port from its paired port. This
  /// will wake up the `.recv` on the paired port, which will return `Ok(None)`.
  pub fn disentangle(&self) {
    let mut tx = self.tx.borrow_mut();
    tx.take();
  }
}

impl Drop for MessagePort {
  fn drop(&mut self) {
    // Close the inbound path before subtracting leftover counts. A peer send
    // that races with this drop then fails instead of enqueueing a message
    // that nobody will receive.
    let (_closed_tx, closed_rx) = unbounded_channel();
    drop(_closed_tx);
    drop(std::mem::replace(self.rx.get_mut(), closed_rx));

    // A closed or discarded port may still hold unread messages. Drop them
    // from the process-wide queue so idle exit is not blocked forever.
    let leftover = self.inbound_queued.swap(0, Ordering::SeqCst);
    if leftover > 0 {
      QUEUED_MESSAGE_PORT_MESSAGES.fetch_sub(leftover, Ordering::SeqCst);
    }
  }
}

pub fn create_entangled_message_port() -> (MessagePort, MessagePort) {
  let (port1_tx, port2_rx) = unbounded_channel::<MessagePortMessage>();
  let (port2_tx, port1_rx) = unbounded_channel::<MessagePortMessage>();
  let port1_queued = Arc::new(AtomicUsize::new(0));
  let port2_queued = Arc::new(AtomicUsize::new(0));

  let port1 = MessagePort {
    rx: RefCell::new(port1_rx),
    tx: RefCell::new(Some(port1_tx)),
    inbound_queued: port1_queued.clone(),
    peer_inbound_queued: port2_queued.clone(),
  };

  let port2 = MessagePort {
    rx: RefCell::new(port2_rx),
    tx: RefCell::new(Some(port2_tx)),
    inbound_queued: port2_queued,
    peer_inbound_queued: port1_queued,
  };

  (port1, port2)
}

pub struct MessagePortResource {
  port: MessagePort,
  cancel: CancelHandle,
}

impl Resource for MessagePortResource {
  fn name(&self) -> Cow<'_, str> {
    "messagePort".into()
  }

  fn close(self: Rc<Self>) {
    self.cancel.cancel();
  }

  fn transfer(
    self: Rc<Self>,
  ) -> Result<Box<dyn TransferredResource>, JsErrorBox> {
    self.cancel.cancel();
    let resource = Rc::try_unwrap(self)
      .map_err(|_| JsErrorBox::from_err(MessagePortError::NotReady))?;
    Ok(Box::new(resource.port))
  }
}

impl TransferredResource for MessagePort {
  fn receive(self: Box<Self>) -> Rc<dyn Resource> {
    Rc::new(MessagePortResource {
      port: *self,
      cancel: CancelHandle::new(),
    })
  }
}

#[op2]
pub fn op_message_port_create_entangled(
  state: &mut OpState,
) -> (ResourceId, ResourceId) {
  let (port1, port2) = create_entangled_message_port();

  let port1_id = state.resource_table.add(MessagePortResource {
    port: port1,
    cancel: CancelHandle::new(),
  });

  let port2_id = state.resource_table.add(MessagePortResource {
    port: port2,
    cancel: CancelHandle::new(),
  });

  (port1_id, port2_id)
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "kind", content = "data", rename_all = "camelCase")]
pub enum JsTransferable {
  ArrayBuffer(u32),
  Resource(String, ResourceId),
  MultiResource(String, Vec<ResourceId>),
}

pub fn deserialize_js_transferables(
  state: &mut OpState,
  js_transferables: Vec<JsTransferable>,
) -> Result<Vec<Transferable>, MessagePortError> {
  let mut transferables = Vec::with_capacity(js_transferables.len());
  for js_transferable in js_transferables {
    match js_transferable {
      JsTransferable::Resource(name, rid) => {
        let resource = state
          .resource_table
          .take_any(rid)
          .map_err(|_| MessagePortError::InvalidTransfer)?;
        let tx = resource.transfer().map_err(MessagePortError::Generic)?;
        transferables.push(Transferable::Resource(name, tx));
      }
      JsTransferable::MultiResource(name, rids) => {
        let mut txs = Vec::with_capacity(rids.len());
        for rid in rids {
          let resource = state
            .resource_table
            .take_any(rid)
            .map_err(|_| MessagePortError::InvalidTransfer)?;
          let tx = resource.transfer().map_err(MessagePortError::Generic)?;
          txs.push(tx);
        }
        transferables.push(Transferable::MultiResource(name, txs));
      }
      JsTransferable::ArrayBuffer(id) => {
        transferables.push(Transferable::ArrayBuffer(id));
      }
    }
  }
  Ok(transferables)
}

pub fn serialize_transferables(
  state: &mut OpState,
  transferables: Vec<Transferable>,
) -> Vec<JsTransferable> {
  let mut js_transferables = Vec::with_capacity(transferables.len());
  for transferable in transferables {
    match transferable {
      Transferable::Resource(name, tx) => {
        let rx = tx.receive();
        let rid = state.resource_table.add_rc_dyn(rx);
        js_transferables.push(JsTransferable::Resource(name, rid));
      }
      Transferable::MultiResource(name, txs) => {
        let rids = txs
          .into_iter()
          .map(|tx| state.resource_table.add_rc_dyn(tx.receive()))
          .collect();
        js_transferables.push(JsTransferable::MultiResource(name, rids));
      }
      Transferable::ArrayBuffer(id) => {
        js_transferables.push(JsTransferable::ArrayBuffer(id));
      }
    }
  }
  js_transferables
}

// `JsMessageData` is returned from the message-receive ops once per delivered
// message, on the hottest worker path. Deriving `ToV8` builds the result object
// directly (interned `data`/`transferables` keys + a single
// `Object::with_prototype_and_properties` call) instead of routing the whole
// struct through serde_v8's `Serializer`, which rebuilt an object per message.
// The `data` buffer and the (usually empty) transferables list still use the
// magic serde_v8 conversion via `#[to_v8(serde)]`. `Deserialize` is kept for the
// post-message ops (which take `JsMessageData` as an input argument) and
// `Serialize` for the one-shot worker-metadata bootstrap in `web_worker.rs`.
#[derive(Deserialize, Serialize, deno_core::ToV8)]
pub struct JsMessageData {
  #[to_v8(serde)]
  pub data: DetachedBuffer,
  #[to_v8(serde)]
  pub transferables: Vec<JsTransferable>,
}

// Returned from the message-receive ops. The overwhelmingly common case is a
// message with no transferables, which is handed to JS as the serialized buffer
// *directly* -- skipping the per-message `{ data, transferables }` object (and
// its empty transferables array) that `JsMessageData` would otherwise allocate
// on the hottest worker path. This mirrors the send side, where
// `op_*_post_message_raw` already bypasses the `JsMessageData` envelope for the
// no-transferables case. When a message does carry transferables it falls back
// to the full `JsMessageData` object; JS disambiguates by checking whether the
// received value is a typed array (`Raw`) or an object (`Full`).
pub enum RecvMessageData {
  Raw(DetachedBuffer),
  Full(JsMessageData),
}

impl<'a> deno_core::ToV8<'a> for RecvMessageData {
  type Error = JsErrorBox;

  fn to_v8<'i>(
    self,
    scope: &mut deno_core::v8::PinScope<'a, 'i>,
  ) -> Result<deno_core::v8::Local<'a, deno_core::v8::Value>, Self::Error> {
    match self {
      RecvMessageData::Raw(buffer) => {
        // Reuse serde_v8's DetachedBuffer conversion (produces a Uint8Array),
        // matching what `JsMessageData::data` yields via `#[to_v8(serde)]`.
        deno_core::serde_v8::to_v8(scope, buffer)
          .map_err(|e| JsErrorBox::generic(e.to_string()))
      }
      RecvMessageData::Full(data) => data
        .to_v8(scope)
        .map_err(|e| JsErrorBox::generic(e.to_string())),
    }
  }
}

impl From<JsMessageData> for RecvMessageData {
  fn from(data: JsMessageData) -> Self {
    if data.transferables.is_empty() {
      RecvMessageData::Raw(data.data)
    } else {
      RecvMessageData::Full(data)
    }
  }
}

#[op2]
pub fn op_message_port_post_message(
  state: &mut OpState,
  #[smi] rid: ResourceId,
  #[serde] data: JsMessageData,
) -> Result<(), MessagePortError> {
  for js_transferable in &data.transferables {
    if let JsTransferable::Resource(_name, id) = js_transferable
      && *id == rid
    {
      return Err(MessagePortError::TransferSelf);
    }
  }

  let resource = state
    .resource_table
    .get::<MessagePortResource>(rid)
    .map_err(MessagePortError::Resource)?;
  resource.port.send(state, data)
}

#[op2]
pub async fn op_message_port_recv_message(
  state: Rc<RefCell<OpState>>,
  #[smi] rid: ResourceId,
) -> Result<Option<RecvMessageData>, MessagePortError> {
  let resource = {
    let state = state.borrow();
    match state.resource_table.get::<MessagePortResource>(rid) {
      Ok(resource) => resource,
      Err(_) => return Ok(None),
    }
  };
  let cancel = RcRef::map(resource.clone(), |r| &r.cancel);
  let message = resource.port.recv(state.clone()).or_cancel(cancel).await?;
  if matches!(message, Ok(Some(_))) {
    mark_message_port_isolate_busy(&state.borrow());
  }
  message
}

fn mark_message_port_isolate_busy(state: &OpState) {
  if let Some(marker) = state.try_borrow::<deno_core::IsolateBusyMarker>() {
    marker.mark_busy();
  }
}

#[op2]
pub fn op_message_port_recv_message_sync(
  state: &mut OpState,
  #[smi] rid: ResourceId,
) -> Result<Option<JsMessageData>, MessagePortError> {
  let resource = state
    .resource_table
    .get::<MessagePortResource>(rid)
    .map_err(MessagePortError::Resource)?;
  let message = resource.port.try_recv_sync(state)?;
  if message.is_some() {
    mark_message_port_isolate_busy(state);
  }
  Ok(message)
}

/// Fast-path post: takes a pre-serialized buffer directly, bypassing
/// the JsMessageData serde overhead. Only for messages with no transferables.
#[op2]
pub fn op_message_port_post_message_raw(
  state: &mut OpState,
  #[smi] rid: ResourceId,
  #[buffer(detach)] data: JsBuffer,
) -> Result<(), MessagePortError> {
  let resource = state
    .resource_table
    .get::<MessagePortResource>(rid)
    .map_err(MessagePortError::Resource)?;
  let detached = DetachedBuffer::from_v8slice(data.into_parts());
  resource.port.send_raw(detached);
  Ok(())
}

#[cfg(test)]
mod tests {
  use std::sync::Mutex;
  use std::thread;

  use super::*;

  static QUEUE_TEST_LOCK: Mutex<()> = Mutex::new(());

  fn test_buffer() -> DetachedBuffer {
    crate::ensure_v8_initialized_for_test();

    thread_local! {
      static ISOLATE: std::cell::RefCell<deno_core::v8::OwnedIsolate> =
        std::cell::RefCell::new(deno_core::v8::Isolate::new(Default::default()));
    }

    ISOLATE.with(|isolate| {
      let mut isolate = isolate.borrow_mut();
      // SAFETY: the backing store is valid for a zero-length test payload, and
      // the thread-local isolate stays alive for the rest of the test process.
      unsafe {
        let store =
          deno_core::v8::ArrayBuffer::new_backing_store(&mut isolate, 0);
        let slice =
          deno_core::serde_v8::V8Slice::<u8>::from_parts(store.into(), 0..0);
        DetachedBuffer::from_v8slice(slice)
      }
    })
  }

  fn drain_one(port: &MessagePort) -> bool {
    port.rx.borrow_mut().try_recv().is_ok()
  }

  #[test]
  fn leftover_drop_clears_unread_queue_count() {
    let _guard = QUEUE_TEST_LOCK.lock().unwrap();
    assert_eq!(queued_message_port_messages(), 0);

    let (port1, port2) = create_entangled_message_port();
    port1.send_raw(test_buffer());
    assert_eq!(queued_message_port_messages(), 1);
    drop(port1);
    drop(port2);
    assert_eq!(queued_message_port_messages(), 0);
  }

  #[test]
  fn send_after_peer_drop_does_not_raise_queue_count() {
    let _guard = QUEUE_TEST_LOCK.lock().unwrap();
    assert_eq!(queued_message_port_messages(), 0);

    let (port1, port2) = create_entangled_message_port();
    drop(port2);
    port1.send_raw(test_buffer());
    assert_eq!(queued_message_port_messages(), 0);
    drop(port1);
    assert_eq!(queued_message_port_messages(), 0);
  }

  #[test]
  fn close_drop_races_peer_send_without_sticking_or_wrapping() {
    let _guard = QUEUE_TEST_LOCK.lock().unwrap();
    assert_eq!(queued_message_port_messages(), 0);

    for _ in 0..2_000 {
      let (port1, port2) = create_entangled_message_port();
      let sender = thread::spawn(move || {
        port1.send_raw(test_buffer());
        port1
      });
      drop(port2);
      let port1 = sender.join().unwrap();
      drop(port1);
      assert_eq!(queued_message_port_messages(), 0);
    }
  }

  #[test]
  fn receive_then_drop_clears_queue_count() {
    let _guard = QUEUE_TEST_LOCK.lock().unwrap();
    assert_eq!(queued_message_port_messages(), 0);

    let (port1, port2) = create_entangled_message_port();
    port1.send_raw(test_buffer());
    assert!(drain_one(&port2));
    port2.note_received();
    drop(port1);
    drop(port2);
    assert_eq!(queued_message_port_messages(), 0);
  }
}
