// Copyright 2018-2026 the Deno authors. MIT license.

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use std::task::Context;

use deno_core::OpState;
use deno_core::error::CoreError;
use deno_core::futures::task::AtomicWaker;

/// Mark the current isolate busy after it receives a cross-thread message.
/// The message may already have left the queue, while the previous idle
/// publication still says the isolate is stalled.
pub fn mark_isolate_busy(state: &OpState) {
  if let Some(handle) = state.try_borrow::<IsolateIdleHandle>() {
    handle.publish(false, None);
  } else if let Some(marker) =
    state.try_borrow::<deno_core::IsolateBusyMarker>()
  {
    marker.mark_busy();
  }
}

pub fn busy_marker(handle: &IsolateIdleHandle) -> deno_core::IsolateBusyMarker {
  let handle = handle.clone();
  deno_core::IsolateBusyMarker::new(move || {
    handle.publish(false, None);
  })
}

/// Ops that only wait for another isolate in this process. They keep a
/// worker alive so a parent can still post a message, but they must not
/// keep the process alive once every runtime is otherwise idle.
pub const CROSS_THREAD_IDLE_OPS: &[&str] = &[
  "op_host_recv_message",
  "op_host_recv_ctrl",
  "op_worker_recv_message",
  "op_message_port_recv_message",
  "op_node_worker_thread_recv_message",
];

/// Shared idle state for one isolate and the workers it spawned.
#[derive(Clone)]
pub struct IsolateIdleHandle {
  inner: Arc<IsolateIdleInner>,
}

struct IsolateIdleInner {
  idle: AtomicBool,
  /// Workers stay unready until user evaluation starts. A parent must not
  /// treat a spawned worker as idle while it is still booting.
  ready: AtomicBool,
  stalled_tla: Mutex<Option<CoreError>>,
  children: Mutex<Vec<IsolateIdleHandle>>,
  self_waker: Arc<AtomicWaker>,
  parent_waker: Option<Arc<AtomicWaker>>,
}

impl IsolateIdleHandle {
  pub fn new() -> Self {
    Self {
      inner: Arc::new(IsolateIdleInner {
        idle: AtomicBool::new(false),
        ready: AtomicBool::new(true),
        stalled_tla: Mutex::new(None),
        children: Mutex::new(Vec::new()),
        self_waker: Arc::new(AtomicWaker::new()),
        parent_waker: None,
      }),
    }
  }

  pub fn spawn_child(&self) -> Self {
    let child = Self {
      inner: Arc::new(IsolateIdleInner {
        idle: AtomicBool::new(false),
        ready: AtomicBool::new(false),
        stalled_tla: Mutex::new(None),
        children: Mutex::new(Vec::new()),
        self_waker: Arc::new(AtomicWaker::new()),
        parent_waker: Some(self.inner.self_waker.clone()),
      }),
    };
    self.inner.children.lock().unwrap().push(child.clone());
    child
  }

  pub fn remove_child(&self, child: &Self) {
    self
      .inner
      .children
      .lock()
      .unwrap()
      .retain(|existing| !Arc::ptr_eq(&existing.inner, &child.inner));
    self.wake_self();
  }

  pub fn register_waker(&self, cx: &Context) {
    self.inner.self_waker.register(cx.waker());
  }

  /// User evaluation has started. Idle publication before this point must
  /// not let the parent decide the process is finished.
  pub fn mark_ready(&self) {
    self.inner.ready.store(true, Ordering::SeqCst);
    self.wake_self();
    if let Some(parent_waker) = &self.inner.parent_waker {
      parent_waker.wake();
    }
  }

  pub fn is_ready(&self) -> bool {
    self.inner.ready.load(Ordering::SeqCst)
  }

  pub fn publish(&self, idle: bool, stalled_tla: Option<CoreError>) {
    let has_stalled_tla = stalled_tla.is_some();
    if idle {
      *self.inner.stalled_tla.lock().unwrap() = stalled_tla;
    } else {
      *self.inner.stalled_tla.lock().unwrap() = None;
    }
    let previous = self.inner.idle.swap(idle, Ordering::SeqCst);
    if previous != idle {
      self.wake_self();
      if let Some(parent_waker) = &self.inner.parent_waker {
        parent_waker.wake();
      }
    } else if idle && has_stalled_tla {
      // A stalled TLA may appear after the isolate was already marked idle.
      if let Some(parent_waker) = &self.inner.parent_waker {
        parent_waker.wake();
      }
    }
  }

  pub fn tree_is_idle(&self) -> bool {
    if !self.inner.ready.load(Ordering::SeqCst)
      || !self.inner.idle.load(Ordering::SeqCst)
    {
      return false;
    }
    self
      .inner
      .children
      .lock()
      .unwrap()
      .iter()
      .all(|child| child.tree_is_idle())
  }

  pub fn take_tree_stalled_tla(&self) -> Option<CoreError> {
    if let Some(error) = self.inner.stalled_tla.lock().unwrap().take() {
      return Some(error);
    }
    for child in self.inner.children.lock().unwrap().iter() {
      if let Some(error) = child.take_tree_stalled_tla() {
        return Some(error);
      }
    }
    None
  }

  fn wake_self(&self) {
    self.inner.self_waker.wake();
  }
}

impl Default for IsolateIdleHandle {
  fn default() -> Self {
    Self::new()
  }
}
