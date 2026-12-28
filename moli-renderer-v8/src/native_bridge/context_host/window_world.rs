//! Wrapper-world membership, separate from a concrete Realm's authority.

use std::{
    collections::HashMap,
    num::NonZeroU64,
    ops::{Deref, DerefMut},
    rc::{Rc, Weak},
    sync::atomic::{AtomicU64, Ordering},
};

use super::{
    OwnerDispatchScope, PageScriptHost, PrebootstrappedChildDefaultContext,
    RuntimeObservableContextToken, WindowExecutionContextAccessPolicy,
    WindowExecutionContextIdentity, WindowExecutionContextOwner,
};
use crate::{
    document_runtime::DomHandle,
    frame_owner_model::{FrameDocumentTaskOwner, FrameId},
};

/// An isolated wrapper world can have a distinct Context in several Windows.
/// An inspector name selects a world within its isolate/session namespace;
/// the stable id identifies that definition independently of member Realms.
/// A Context token identifies only one concrete Realm.
///
/// Allocation is process-wide because related Pages can share an isolate but
/// have separate Hosts and Host-local Realm-token counters. This identity is
/// never used to authorize a Window operation or to revive a retired Realm.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) struct IsolatedWindowWorldId(NonZeroU64);

impl IsolatedWindowWorldId {
    pub(crate) fn allocate() -> anyhow::Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let value = NEXT
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |value| {
                value.checked_add(1)
            })
            .map_err(|_| anyhow::anyhow!("isolated Window world identity exhausted"))?;
        Ok(Self(
            NonZeroU64::new(value).expect("isolated world identities start at one"),
        ))
    }
}

pub(crate) fn install_isolated_window_world_for_context(
    context: v8::Local<'_, v8::Context>,
    world: IsolatedWindowWorldId,
) {
    assert!(
        context.get_slot::<IsolatedWindowWorldId>().is_none(),
        "a Context's wrapper-world identity is immutable"
    );
    let previous = context.set_slot(Rc::new(world));
    debug_assert!(previous.is_none());
}

/// Main-world Contexts carry no isolated-world slot. This is a native slot
/// read, with no property lookup, wrapper creation, or layout side effect.
pub(crate) fn isolated_window_world_for_context(
    context: v8::Local<'_, v8::Context>,
) -> Option<IsolatedWindowWorldId> {
    context
        .get_slot::<IsolatedWindowWorldId>()
        .as_deref()
        .copied()
}

/// Shared by a world's concrete Window Contexts. World definitions carry no
/// execution authority; access policy and retirement belong to member Realms.
pub(crate) struct IsolatedWindowWorld {
    pub(crate) id: IsolatedWindowWorldId,
    pub(crate) name: String,
    // Anonymous worlds have no session/name entry to look up in other frames.
    anonymous_policy: Option<Rc<crate::content_security_policy::IsolatedWorldTrustedTypesPolicy>>,
    pub(crate) devtools_session: Option<moli_page_types::DevToolsSessionKey>,
}

// Kept on the renderer isolate, not on a frame or Context. Weak definitions
// cannot retain an outgoing Realm/Host. Sessions remain separate inspector
// namespaces; closing one removes its names without granting another session
// authority over the retired member Contexts.
#[derive(Default)]
struct InspectorWindowWorlds {
    names:
        HashMap<(Option<moli_page_types::DevToolsSessionKey>, String), Weak<IsolatedWindowWorld>>,
}

impl IsolatedWindowWorld {
    pub(crate) fn for_inspector(
        isolate: &mut v8::OwnedIsolate,
        name: &str,
        devtools_session: Option<moli_page_types::DevToolsSessionKey>,
        anonymous_policy: Option<
            Rc<crate::content_security_policy::IsolatedWorldTrustedTypesPolicy>,
        >,
    ) -> anyhow::Result<Rc<Self>> {
        if name.is_empty() {
            return Ok(Rc::new(Self {
                id: IsolatedWindowWorldId::allocate()?,
                name: String::new(),
                devtools_session,
                anonymous_policy,
            }));
        }
        Self::ensure_named(isolate, name, devtools_session)
    }

    fn ensure_named(
        isolate: &mut v8::OwnedIsolate,
        name: &str,
        devtools_session: Option<moli_page_types::DevToolsSessionKey>,
    ) -> anyhow::Result<Rc<Self>> {
        if isolate.get_slot::<InspectorWindowWorlds>().is_none() {
            isolate.set_slot(InspectorWindowWorlds::default());
        }
        let definitions = isolate.get_slot_mut::<InspectorWindowWorlds>().unwrap();
        definitions
            .names
            .retain(|_, world| world.strong_count() != 0);
        let key = (devtools_session.clone(), name.to_owned());
        if let Some(world) = definitions.names.get(&key).and_then(Weak::upgrade) {
            return Ok(world);
        }
        let world = Rc::new(Self {
            id: IsolatedWindowWorldId::allocate()?,
            name: name.to_owned(),
            anonymous_policy: None,
            devtools_session,
        });
        definitions.names.insert(key, Rc::downgrade(&world));
        Ok(world)
    }

    #[cfg(feature = "devtools")]
    pub(crate) fn forget_session(
        isolate: &mut v8::OwnedIsolate,
        session: &moli_page_types::DevToolsSessionKey,
    ) {
        if let Some(definitions) = isolate.get_slot_mut::<InspectorWindowWorlds>() {
            definitions.names.retain(|(owner, _), world| {
                owner.as_ref() != Some(session) && world.strong_count() != 0
            });
        }
    }
}

pub(crate) fn install_isolated_window_world_definition(
    context: v8::Local<'_, v8::Context>,
    world: Rc<IsolatedWindowWorld>,
) {
    install_isolated_window_world_for_context(context, world.id);
    if let Some(policy) = &world.anonymous_policy {
        context.set_slot(policy.clone());
    }
    let previous = context.set_slot(world);
    assert!(
        previous.is_none(),
        "a Context has one wrapper-world definition"
    );
}

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
struct WorldMemberKey {
    world: IsolatedWindowWorldId,
    owner: WindowExecutionContextOwner,
}

struct WorldMember {
    token: RuntimeObservableContextToken,
    context: Rc<v8::Weak<v8::Context>>,
}

#[derive(Clone, Eq, Hash, PartialEq)]
struct WorldProxyKey {
    world: IsolatedWindowWorldId,
    frame: FrameId,
}

struct IsolatedChildWindowProxy {
    world: Rc<IsolatedWindowWorld>,
    access_policy: WindowExecutionContextAccessPolicy,
    child_handle: DomHandle,
    proxy: Rc<v8::Weak<v8::Object>>,
    context: Rc<v8::Weak<v8::Context>>,
    first_token: RuntimeObservableContextToken,
    current_token: RuntimeObservableContextToken,
}

/// Only a WindowProxy exposed to a related Page follows the top-level
/// browsing context across commits. Page-local inspector worlds still retire.
struct ProjectedPageWindow;

pub(crate) struct DetachedPageWindowProxy {
    world: Rc<IsolatedWindowWorld>,
    access_policy: WindowExecutionContextAccessPolicy,
    proxy: v8::Weak<v8::Object>,
}

pub(crate) struct PrebootstrappedIsolatedWindowContext {
    pub(crate) world: Rc<IsolatedWindowWorld>,
    pub(crate) access_policy: WindowExecutionContextAccessPolicy,
    pub(crate) frame_id: Option<String>,
    pub(crate) child_handle: Option<DomHandle>,
    pub(crate) document_owner: FrameDocumentTaskOwner,
    pub(crate) runtime: crate::script_vm::WindowRealmRuntime,
}

#[derive(Default)]
struct IsolatedWindowContexts {
    members: HashMap<WorldMemberKey, WorldMember>,
    child_proxies: HashMap<WorldProxyKey, IsolatedChildWindowProxy>,
    pending: Vec<PrebootstrappedIsolatedWindowContext>,
}

/// ScriptVm owns this existing prebootstrap residence. The Host keeps only its
/// Weak reference, so Context-owned Hosts cannot strongly root their Contexts.
/// Isolated state is allocated only when an isolated world is actually used.
#[derive(Default)]
pub(crate) struct PrebootstrappedWindowContexts {
    child_defaults: HashMap<DomHandle, PrebootstrappedChildDefaultContext>,
    isolated: Option<Box<IsolatedWindowContexts>>,
}

impl Deref for PrebootstrappedWindowContexts {
    type Target = HashMap<DomHandle, PrebootstrappedChildDefaultContext>;

    fn deref(&self) -> &Self::Target {
        &self.child_defaults
    }
}

impl DerefMut for PrebootstrappedWindowContexts {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.child_defaults
    }
}

impl PrebootstrappedWindowContexts {
    #[cfg(test)]
    pub(crate) fn pending_isolated_count_for_test(&self) -> usize {
        self.isolated
            .as_ref()
            .map_or(0, |state| state.pending.len())
    }

    pub(crate) fn take_pending_isolated(&mut self) -> Vec<PrebootstrappedIsolatedWindowContext> {
        self.isolated
            .as_mut()
            .map(|state| std::mem::take(&mut state.pending))
            .unwrap_or_default()
    }

    pub(crate) fn forget_isolated_context(&mut self, token: RuntimeObservableContextToken) {
        if let Some(state) = self.isolated.as_mut() {
            state.members.retain(|_, member| member.token != token);
        }
        self.release_empty_isolated_state();
    }

    pub(crate) fn forget_isolated_proxy_for_context(
        &mut self,
        token: RuntimeObservableContextToken,
    ) {
        if let Some(state) = self.isolated.as_mut() {
            state
                .child_proxies
                .retain(|_, proxy| proxy.current_token != token);
        }
        self.release_empty_isolated_state();
    }

    #[cfg(feature = "devtools")]
    pub(crate) fn forget_isolated_proxies_for_session(
        &mut self,
        session: &moli_page_types::DevToolsSessionKey,
    ) {
        if let Some(state) = self.isolated.as_mut() {
            state
                .child_proxies
                .retain(|_, record| record.world.devtools_session.as_ref() != Some(session));
        }
        self.release_empty_isolated_state();
    }

    fn forget_collected_isolated_proxy(
        &mut self,
        key: &WorldProxyKey,
        first_token: RuntimeObservableContextToken,
    ) {
        if let Some(state) = self.isolated.as_mut()
            && state
                .child_proxies
                .get(key)
                .is_some_and(|proxy| proxy.first_token == first_token)
        {
            state.child_proxies.remove(key);
        }
        self.release_empty_isolated_state();
    }

    fn release_empty_isolated_state(&mut self) {
        if self.isolated.as_ref().is_some_and(|state| {
            state.members.is_empty() && state.child_proxies.is_empty() && state.pending.is_empty()
        }) {
            self.isolated = None;
        }
    }
}

impl PageScriptHost {
    #[cfg(test)]
    pub(crate) fn fail_next_reused_isolated_proxy_bootstrap_for_test(&self) {
        self.force_reused_isolated_proxy_bootstrap_failure.set(true);
    }

    pub(crate) fn child_has_isolated_window_proxies(&self, child_handle: DomHandle) -> bool {
        let Some(store) = self
            .child_default_context_bootstrap
            .as_ref()
            .and_then(|config| config.pending_contexts.upgrade())
        else {
            return false;
        };
        let store = store.borrow();
        let Some(state) = store
            .isolated
            .as_ref()
            .filter(|state| !state.child_proxies.is_empty())
        else {
            return false;
        };
        let Some(frame) = self.frame_owner_frame_id_for_child_handle(child_handle) else {
            return false;
        };
        state.child_proxies.iter().any(|(key, record)| {
            key.frame == frame && record.child_handle == child_handle && !record.proxy.is_empty()
        })
    }

    pub(crate) fn reusable_isolated_child_window_proxy<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_, ()>,
        world: IsolatedWindowWorldId,
        child_handle: DomHandle,
        expected_owner: FrameDocumentTaskOwner,
    ) -> anyhow::Result<Option<v8::Local<'s, v8::Object>>> {
        anyhow::ensure!(
            self.current_child_document_task_owner(child_handle) == Some(expected_owner),
            "isolated proxy bootstrap lost its current Document owner"
        );
        let Some(frame) = self.frame_owner_frame_id_for_child_handle(child_handle) else {
            return Ok(None);
        };
        let Some(store) = self
            .child_default_context_bootstrap
            .as_ref()
            .and_then(|config| config.pending_contexts.upgrade())
        else {
            return Ok(None);
        };
        let record = store
            .borrow()
            .isolated
            .as_ref()
            .and_then(|state| state.child_proxies.get(&WorldProxyKey { world, frame }))
            .map(|record| (record.proxy.clone(), record.context.clone()));
        let Some((weak_proxy, weak_context)) = record else {
            return Ok(None);
        };
        let Some(proxy) = weak_proxy.to_local(scope) else {
            return Ok(None);
        };
        if let Some(context) = weak_context.to_local(scope) {
            anyhow::ensure!(
                !self
                    .window_execution_context_identity_for_access_check(context)
                    .is_some_and(
                        |identity| self.window_execution_context_identity_is_current(identity)
                    ),
                "isolated WindowProxy still has a current inner Realm"
            );
            context.detach_global();
        }
        Ok(Some(proxy))
    }

    pub(crate) fn note_reused_isolated_proxy_context(
        &self,
        scope: &mut v8::PinScope<'_, '_, ()>,
        context: v8::Local<'_, v8::Context>,
        child_handle: DomHandle,
        token: RuntimeObservableContextToken,
    ) -> anyhow::Result<()> {
        let world = isolated_window_world_for_context(context)
            .ok_or_else(|| anyhow::anyhow!("reused isolated proxy has no wrapper world"))?;
        let frame = self
            .frame_owner_frame_id_for_child_handle(child_handle)
            .ok_or_else(|| anyhow::anyhow!("reused isolated proxy lost its frame"))?;
        let store = self
            .child_default_context_bootstrap
            .as_ref()
            .and_then(|config| config.pending_contexts.upgrade())
            .ok_or_else(|| anyhow::anyhow!("reused isolated proxy lost its bootstrap owner"))?;
        let context = Rc::new(v8::Weak::new(scope, context));
        let mut store = store.borrow_mut();
        let record = store
            .isolated
            .as_mut()
            .and_then(|state| state.child_proxies.get_mut(&WorldProxyKey { world, frame }))
            .ok_or_else(|| anyhow::anyhow!("reused isolated proxy lost its weak record"))?;
        // Track the attached inner Context even before fallible bootstrap.
        // A later attempt must not attach this proxy over a still-live Realm.
        record.context = context;
        record.current_token = token;
        #[cfg(test)]
        if self
            .force_reused_isolated_proxy_bootstrap_failure
            .replace(false)
        {
            anyhow::bail!("forced isolated WindowProxy bootstrap failure after attachment");
        }
        Ok(())
    }

    /// Restore already-exposed proxies before the navigation commit can run
    /// author callbacks. The weak proxy index never roots an outgoing Realm.
    pub(crate) fn restore_child_isolated_window_proxies(
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut Self,
        child_handle: DomHandle,
        expected_owner: FrameDocumentTaskOwner,
    ) -> anyhow::Result<usize> {
        let host = unsafe { &*host_ptr };
        let Some(frame) = host.frame_owner_frame_id_for_child_handle(child_handle) else {
            return Ok(0);
        };
        let Some(store) = host
            .child_default_context_bootstrap
            .as_ref()
            .and_then(|config| config.pending_contexts.upgrade())
        else {
            return Ok(0);
        };
        let worlds = store
            .borrow()
            .isolated
            .as_ref()
            .map(|state| {
                state
                    .child_proxies
                    .iter()
                    .filter(|(key, record)| {
                        key.frame == frame
                            && record.child_handle == child_handle
                            && !record.proxy.is_empty()
                    })
                    .map(|(_, record)| (record.world.clone(), record.access_policy))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        if worlds.is_empty() {
            return Ok(0);
        }
        anyhow::ensure!(
            unsafe { &*host_ptr }.current_child_document_task_owner(child_handle)
                == Some(expected_owner),
            "isolated proxy restoration lost its committed Document"
        );
        let target = unsafe { &mut *host_ptr }
            .ensure_prebootstrapped_child_default_context(scope, child_handle)?;
        let target = unsafe { &*host_ptr }
            .window_execution_context_identity_for_access_check(target)
            .ok_or_else(|| anyhow::anyhow!("replacement Window has no registered default Realm"))?;
        let count = worlds.len();
        for (world, access_policy) in worlds {
            anyhow::ensure!(
                unsafe { &*host_ptr }.current_child_document_task_owner(child_handle)
                    == Some(expected_owner),
                "child Document changed during isolated proxy restoration"
            );
            ensure_isolated_window_world_member(
                scope,
                host_ptr,
                target,
                world,
                access_policy,
                None,
            )?;
        }
        Ok(count)
    }

    /// The main document is still current. Freeze the outgoing global's
    /// Document for retained closures, then detach its proxy. Only the proxy
    /// crosses the commit, never its Context, Host, or security token.
    pub(crate) fn detach_projected_page_windows(scope: &mut v8::PinScope<'_, '_>) {
        let Some(host_ptr) =
            crate::util::context_host_ptr_from_context_slot(scope.get_current_context())
        else {
            return;
        };
        let candidates = unsafe { &*host_ptr }.isolated_window_contexts_for_security_refresh();
        if candidates.is_empty() {
            return;
        }
        let Some(environment) = unsafe { &*host_ptr }.page_script_environment() else {
            return;
        };
        let mut proxies = Vec::new();
        for (token, weak) in candidates {
            let Some(context) = weak.to_local(scope) else {
                continue;
            };
            if context.get_slot::<ProjectedPageWindow>().is_none()
                || crate::util::context_host_ptr_from_context_slot(context) != Some(host_ptr)
            {
                continue;
            }
            let Some(identity) =
                unsafe { &*host_ptr }.window_execution_context_identity_for_access_check(context)
            else {
                continue;
            };
            if identity.realm_token() != token
                || identity.dispatch_scope() != OwnerDispatchScope::Top
                || !unsafe { &*host_ptr }.window_execution_context_identity_is_current(identity)
            {
                continue;
            }
            let world = context
                .get_slot::<IsolatedWindowWorld>()
                .expect("a projected isolated Window has a wrapper world");
            let scope = &mut v8::ContextScope::new(scope, context);
            crate::context_bootstrap::retain_window_document_in_retired_realm(scope);
            let global = context.global(scope);
            let proxy = v8::Weak::new(scope, global);
            context.detach_global();
            proxies.push(DetachedPageWindowProxy {
                world,
                access_policy: identity.access_policy(),
                proxy,
            });
        }
        environment.park_projected_page_windows(proxies);
    }

    pub(crate) fn restore_projected_page_windows(
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut Self,
        proxies: Vec<DetachedPageWindowProxy>,
    ) -> anyhow::Result<()> {
        let main = scope.get_current_context();
        let target = unsafe { &*host_ptr }
            .window_execution_context_identity_for_access_check(main)
            .ok_or_else(|| anyhow::anyhow!("replacement Page has no registered default Realm"))?;
        for record in proxies {
            let Some(proxy) = record.proxy.to_local(scope) else {
                continue;
            };
            anyhow::ensure!(
                target.dispatch_scope() == OwnerDispatchScope::Top
                    && unsafe { &*host_ptr }.window_execution_context_identity_is_current(target),
                "replacement Page changed during isolated WindowProxy restoration"
            );
            let context = ensure_isolated_window_world_member(
                scope,
                host_ptr,
                target,
                record.world,
                record.access_policy,
                Some(proxy),
            )?;
            let _ = context.set_slot(Rc::new(ProjectedPageWindow));
        }
        Ok(())
    }

    pub(crate) fn detach_isolated_proxy_after_aborted_context(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        context: v8::Local<'_, v8::Context>,
    ) {
        let Some(store) = self
            .child_default_context_bootstrap
            .as_ref()
            .and_then(|config| config.pending_contexts.upgrade())
        else {
            return;
        };
        let proxies = store
            .borrow()
            .isolated
            .as_ref()
            .map(|state| {
                state
                    .child_proxies
                    .values()
                    .map(|record| record.proxy.clone())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let global = context.global(scope);
        if proxies.into_iter().any(|proxy| {
            proxy
                .to_local(scope)
                .is_some_and(|proxy| proxy.strict_equals(global.into()))
        }) {
            context.detach_global();
        }
    }

    pub(super) fn isolated_window_contexts_for_security_refresh(
        &self,
    ) -> Vec<(RuntimeObservableContextToken, Rc<v8::Weak<v8::Context>>)> {
        let Some(store) = self
            .child_default_context_bootstrap
            .as_ref()
            .and_then(|config| config.pending_contexts.upgrade())
        else {
            return Vec::new();
        };
        let store = store.borrow();
        store
            .isolated
            .as_ref()
            .map(|state| {
                state
                    .members
                    .values()
                    .map(|member| (member.token, member.context.clone()))
                    .collect()
            })
            .unwrap_or_default()
    }
}

pub(crate) fn remember_isolated_window_context(
    scope: &mut v8::PinScope<'_, '_>,
    host_ptr: *mut PageScriptHost,
    context: v8::Local<'_, v8::Context>,
) -> anyhow::Result<()> {
    let world = context
        .get_slot::<IsolatedWindowWorld>()
        .ok_or_else(|| anyhow::anyhow!("isolated Context has no wrapper-world definition"))?;
    let identity = unsafe { &*host_ptr }
        .window_execution_context_identity_for_access_check(context)
        .ok_or_else(|| anyhow::anyhow!("isolated Context has no registered Window Realm"))?;
    let store = unsafe { &*host_ptr }
        .child_default_context_bootstrap
        .as_ref()
        .and_then(|config| config.pending_contexts.upgrade())
        .ok_or_else(|| anyhow::anyhow!("Window bootstrap owner was retired"))?;
    let key = WorldMemberKey {
        world: world.id,
        owner: identity.owner(),
    };
    let token = identity.realm_token();
    let weak_store = Rc::downgrade(&store);
    let weak = v8::Weak::with_finalizer(
        scope,
        context,
        Box::new(move |_| {
            if let Some(store) = weak_store.upgrade() {
                store.borrow_mut().forget_isolated_context(token);
            }
        }),
    );
    let weak = Rc::new(weak);
    store
        .borrow_mut()
        .isolated
        .get_or_insert_with(Default::default)
        .members
        .insert(
            key,
            WorldMember {
                token,
                context: weak.clone(),
            },
        );
    if let OwnerDispatchScope::Child(child_handle) = identity.dispatch_scope() {
        remember_isolated_child_window_proxy(
            scope,
            host_ptr,
            context,
            world,
            child_handle,
            token,
            weak,
            &store,
        )?;
    }
    Ok(())
}

fn remember_isolated_child_window_proxy(
    scope: &mut v8::PinScope<'_, '_>,
    host_ptr: *mut PageScriptHost,
    context: v8::Local<'_, v8::Context>,
    world: Rc<IsolatedWindowWorld>,
    child_handle: DomHandle,
    token: RuntimeObservableContextToken,
    context_weak: Rc<v8::Weak<v8::Context>>,
    store: &super::SharedPrebootstrappedChildDefaultContexts,
) -> anyhow::Result<()> {
    let frame = unsafe { &*host_ptr }
        .frame_owner_frame_id_for_child_handle(child_handle)
        .ok_or_else(|| anyhow::anyhow!("isolated proxy has no live frame"))?;
    let access_policy = unsafe { &*host_ptr }
        .window_execution_context_identity_for_access_check(context)
        .ok_or_else(|| anyhow::anyhow!("isolated proxy has no registered Realm"))?
        .access_policy();
    let key = WorldProxyKey {
        world: world.id,
        frame,
    };
    let proxy = context.global(scope);
    let existing = store
        .borrow()
        .isolated
        .as_ref()
        .and_then(|state| state.child_proxies.get(&key))
        .map(|record| record.proxy.clone());
    if let Some(existing) = existing.and_then(|proxy| proxy.to_local(scope)) {
        anyhow::ensure!(
            existing.strict_equals(proxy.into()),
            "one frame and world cannot publish two WindowProxies"
        );
        let mut store = store.borrow_mut();
        let record = store
            .isolated
            .as_mut()
            .unwrap()
            .child_proxies
            .get_mut(&key)
            .unwrap();
        record.current_token = token;
        record.access_policy = access_policy;
        record.context = context_weak;
        return Ok(());
    }
    let weak_store = Rc::downgrade(store);
    let collected_key = key.clone();
    let weak = v8::Weak::with_finalizer(
        scope,
        proxy,
        Box::new(move |_| {
            if let Some(store) = weak_store.upgrade() {
                store
                    .borrow_mut()
                    .forget_collected_isolated_proxy(&collected_key, token);
            }
        }),
    );
    store
        .borrow_mut()
        .isolated
        .get_or_insert_with(Default::default)
        .child_proxies
        .insert(
            key,
            IsolatedChildWindowProxy {
                world,
                access_policy,
                child_handle,
                proxy: Rc::new(weak),
                context: context_weak,
                first_token: token,
                current_token: token,
            },
        );
    Ok(())
}

/// Resolve a target Window's concrete Context in the accessing world's view.
/// This is an object projection, not an authorization to execute a Window API.
/// Creating a missing member requires both exact live Realm identities. A
/// cross-origin WindowProxy can be returned without permission to read its
/// Document; V8's access handlers and event delivery enforce that permission.
/// No Host/store borrow crosses bootstrap or V8 calls.
pub(crate) fn window_context_in_wrapper_world<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Context>,
    accessing: v8::Local<'s, v8::Context>,
) -> anyhow::Result<Option<v8::Local<'s, v8::Context>>> {
    let target_world = isolated_window_world_for_context(target);
    let accessing_world = isolated_window_world_for_context(accessing);
    if target_world == accessing_world {
        return Ok(Some(target));
    }
    let Some(target_host_ptr) = crate::util::context_host_ptr_from_context_slot(target) else {
        return Ok(None);
    };
    let Some(accessing_host_ptr) = crate::util::context_host_ptr_from_context_slot(accessing)
    else {
        return Ok(None);
    };
    let target_identity = unsafe { &*target_host_ptr }
        .window_execution_context_identity_for_access_check(target)
        .ok_or_else(|| anyhow::anyhow!("target Window Realm was retired"))?;
    let accessing_identity = unsafe { &*accessing_host_ptr }
        .window_execution_context_identity_for_access_check(accessing)
        .ok_or_else(|| anyhow::anyhow!("accessing Window Realm was retired"))?;
    anyhow::ensure!(
        unsafe { &*target_host_ptr }.window_execution_context_identity_is_current(target_identity)
            && unsafe { &*accessing_host_ptr }
                .window_execution_context_identity_is_current(accessing_identity),
        "wrapper-world Window Realm was retired"
    );
    if target_host_ptr == accessing_host_ptr
        && target_identity.owner() == accessing_identity.owner()
    {
        return Ok(Some(accessing));
    }
    if accessing_world.is_none() {
        return Ok(unsafe { &*target_host_ptr }
            .window_execution_context(
                scope,
                target_identity.owner(),
                target_identity.dispatch_scope(),
            )
            .map(|(_, context)| context));
    }
    let world = accessing
        .get_slot::<IsolatedWindowWorld>()
        .ok_or_else(|| anyhow::anyhow!("accessing Context has no wrapper-world definition"))?;
    ensure_isolated_window_world_member(
        scope,
        target_host_ptr,
        target_identity,
        world,
        accessing_identity.access_policy(),
        None,
    )
    .map(Some)
}

pub(crate) fn window_in_wrapper_world<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    accessing: v8::Local<'s, v8::Context>,
) -> anyhow::Result<Option<v8::Local<'s, v8::Object>>> {
    let Some(context) = target.get_creation_context(scope) else {
        return Ok(None);
    };
    if !target.strict_equals(context.global(scope).into()) {
        return Ok(None);
    }
    let Some(view) = window_context_in_wrapper_world(scope, context, accessing)? else {
        return Ok(None);
    };
    if isolated_window_world_for_context(view).is_some()
        && crate::util::context_host_ptr_from_context_slot(view)
            != crate::util::context_host_ptr_from_context_slot(accessing)
        && view.get_slot::<ProjectedPageWindow>().is_none()
    {
        let _ = view.set_slot(Rc::new(ProjectedPageWindow));
    }
    Ok(Some(view.global(scope)))
}

pub(crate) enum WindowEventAccess {
    Unmanaged,
    Retired,
    Denied,
    Allowed,
}

pub(crate) fn window_event_access<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    accessing: v8::Local<'s, v8::Context>,
) -> WindowEventAccess {
    let Some(target_context) = target.get_creation_context(scope) else {
        return WindowEventAccess::Unmanaged;
    };
    if !target.strict_equals(target_context.global(scope).into()) {
        return WindowEventAccess::Unmanaged;
    }
    let Some(target_host) = crate::util::context_host_ptr_from_context_slot(target_context) else {
        return WindowEventAccess::Unmanaged;
    };
    let Some(accessing_host) = crate::util::context_host_ptr_from_context_slot(accessing) else {
        return WindowEventAccess::Unmanaged;
    };
    let Some(target_identity) =
        unsafe { &*target_host }.window_execution_context_identity_for_access_check(target_context)
    else {
        return WindowEventAccess::Retired;
    };
    let Some(accessing_identity) =
        unsafe { &*accessing_host }.window_execution_context_identity_for_access_check(accessing)
    else {
        return WindowEventAccess::Retired;
    };
    if !unsafe { &*target_host }.window_execution_context_identity_is_current(target_identity)
        || !unsafe { &*accessing_host }
            .window_execution_context_identity_is_current(accessing_identity)
    {
        return WindowEventAccess::Retired;
    }
    if let Some(id) = isolated_window_world_for_context(accessing) {
        // Blink's ShouldAllowAccessToV8Context requires the target Context to
        // be in the listener's world, then permits a non-main-world view. This
        // does not permit ordinary cross-origin Window property access.
        return if accessing
            .get_slot::<IsolatedWindowWorld>()
            .is_some_and(|world| world.id == id)
        {
            WindowEventAccess::Allowed
        } else {
            WindowEventAccess::Denied
        };
    }
    let allowed = if target_host == accessing_host {
        unsafe { &*target_host }
            .window_execution_context_can_access(accessing_identity, target_identity)
    } else {
        // An initial about:blank can inherit its opener's opaque origin
        // across Pages. Use the same token and origin checks as Window
        // property access, after checking both contexts are still current.
        crate::native_bridge::window_contexts_allow_access(scope, accessing, target_context)
    };
    if allowed {
        WindowEventAccess::Allowed
    } else {
        WindowEventAccess::Denied
    }
}

fn ensure_isolated_window_world_member<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    host_ptr: *mut PageScriptHost,
    target: WindowExecutionContextIdentity,
    world: Rc<IsolatedWindowWorld>,
    access_policy: WindowExecutionContextAccessPolicy,
    page_proxy: Option<v8::Local<'s, v8::Object>>,
) -> anyhow::Result<v8::Local<'s, v8::Context>> {
    let config = unsafe { &*host_ptr }
        .child_default_context_bootstrap
        .clone()
        .ok_or_else(|| anyhow::anyhow!("Window bootstrap is unavailable"))?;
    let store = config
        .pending_contexts
        .upgrade()
        .ok_or_else(|| anyhow::anyhow!("Window bootstrap owner was retired"))?;
    let key = WorldMemberKey {
        world: world.id,
        owner: target.owner(),
    };
    let candidate = store
        .borrow()
        .isolated
        .as_ref()
        .and_then(|state| state.members.get(&key))
        .map(|member| (member.token, member.context.clone()));
    if let Some((token, weak)) = candidate
        && let Some(context) = weak.to_local(scope)
        && crate::util::context_host_ptr_from_context_slot(context) == Some(host_ptr)
        && let Some(identity) =
            unsafe { &*host_ptr }.window_execution_context_identity_for_access_check(context)
        && identity.realm_token() == token
        && identity.owner() == target.owner()
        && identity.dispatch_scope() == target.dispatch_scope()
        && unsafe { &*host_ptr }.window_execution_context_identity_is_current(identity)
    {
        anyhow::ensure!(
            page_proxy.is_none_or(|proxy| proxy.strict_equals(context.global(scope).into())),
            "one Page and world cannot publish two WindowProxies"
        );
        return Ok(context);
    }
    let (child_handle, document_owner, frame_id) = match target.dispatch_scope() {
        OwnerDispatchScope::Top => (
            None,
            unsafe { &*host_ptr }.current_main_document_task_owner(),
            None,
        ),
        OwnerDispatchScope::Child(handle) => (
            Some(handle),
            unsafe { &*host_ptr }.current_child_document_task_owner(handle),
            unsafe { &*host_ptr }
                .frame_owner_frame_id_for_child_handle(handle)
                .map(|id| id.0),
        ),
        OwnerDispatchScope::LightweightPopup(_) => {
            anyhow::bail!("popup has no independent Window Realm")
        }
    };
    let document_owner =
        document_owner.ok_or_else(|| anyhow::anyhow!("target Window has no current Document"))?;
    anyhow::ensure!(
        target.owner() == WindowExecutionContextOwner::Frame(document_owner.local_window_id),
        "target Window changed before world bootstrap"
    );
    let host = config
        .host
        .upgrade()
        .ok_or_else(|| anyhow::anyhow!("Window Host was retired"))?;
    let template = unsafe { &*host_ptr }
        .bridge
        .bindings
        .window_global_template(scope);
    let indexed_db = unsafe { &*host_ptr }.indexed_db_manager.clone();
    let runtime = crate::script_vm::bootstrap_isolated_window_context_in_scope(
        scope,
        template,
        host,
        config.resource_owner_id,
        &config.promise_reject_dispatch,
        indexed_db,
        child_handle,
        document_owner,
        world.clone(),
        access_policy,
        page_proxy,
    )?;
    let context = v8::Local::new(scope, &runtime.context);
    store
        .borrow_mut()
        .isolated
        .get_or_insert_with(Default::default)
        .pending
        .push(PrebootstrappedIsolatedWindowContext {
            world,
            access_policy,
            frame_id,
            child_handle,
            document_owner,
            runtime,
        });
    Ok(context)
}
