use super::*;
use crate::stylesheet_blocking::StylesheetImportRuleId;
use moli_css_parse::stylesheet_import_url_identity as import_url_identity;

#[derive(Debug, Default)]
pub(crate) struct LiveStylesheetRegistry {
    next_id: Cell<u64>,
    entries: RefCell<HashMap<StylesheetId, RcWeak<LiveStylesheet>>>,
    initial_contents_cache:
        RefCell<HashMap<StylesheetContentsCacheKey, StdWeak<SharedStylesheetContents>>>,
    next_wrapper_lease_id: Cell<u64>,
    wrapper_leases:
        RefCell<HashMap<StylesheetWrapperLeaseId, RcWeak<RefCell<Option<LiveStylesheetRef>>>>>,
    next_rule_wrapper_lease_id: Cell<u64>,
    rule_wrapper_leases: RefCell<
        HashMap<
            StylesheetRuleWrapperLeaseId,
            RcWeak<RefCell<Option<StylesheetRuleWrapperBinding>>>,
        >,
    >,
}

impl LiveStylesheetRegistry {
    const MAX_INLINE_CONTENTS_CACHE_ENTRIES: usize = 256;

    pub(crate) fn create(
        &self,
        css_text: &str,
        base_url: url::Url,
        quirks_mode: QuirksMode,
        allow_import_rules: AllowImportRules,
        shared_lock: SharedRwLock,
    ) -> LiveStylesheetRef {
        self.create_with_parsed(
            css_text,
            base_url,
            quirks_mode,
            allow_import_rules,
            shared_lock,
            None,
        )
    }

    fn create_with_parsed(
        &self,
        css_text: &str,
        base_url: url::Url,
        quirks_mode: QuirksMode,
        allow_import_rules: AllowImportRules,
        shared_lock: SharedRwLock,
        parsed_stylesheet: Option<&StylesheetImportParsedResponse>,
    ) -> LiveStylesheetRef {
        let id = self.allocate_id();
        let stylesheet = Rc::new(LiveStylesheet::parse(
            id,
            css_text,
            base_url,
            quirks_mode,
            allow_import_rules,
            shared_lock,
            parsed_stylesheet,
        ));
        self.entries
            .borrow_mut()
            .insert(id, Rc::downgrade(&stylesheet));
        stylesheet
    }

    pub(crate) fn create_inline_with_shared_initial_contents(
        &self,
        css_text: &str,
        base_url: url::Url,
        quirks_mode: QuirksMode,
        shared_lock: SharedRwLock,
    ) -> LiveStylesheetRef {
        self.create_with_shared_initial_contents(
            css_text,
            base_url,
            quirks_mode,
            AllowImportRules::Yes,
            shared_lock,
            None,
        )
    }

    fn create_with_shared_initial_contents(
        &self,
        css_text: &str,
        base_url: url::Url,
        quirks_mode: QuirksMode,
        allow_import_rules: AllowImportRules,
        shared_lock: SharedRwLock,
        parsed_stylesheet: Option<&StylesheetImportParsedResponse>,
    ) -> LiveStylesheetRef {
        // Import-bearing sheets never enter this cache because every import
        // edge owns an independently mutable child stylesheet graph.
        let key =
            StylesheetContentsCacheKey::new(css_text, &base_url, quirks_mode, allow_import_rules);
        if let Some(shared_contents) = self.cached_initial_contents(&key) {
            drop(LiveStylesheet::take_matching_parsed_stylesheet(
                parsed_stylesheet,
                &base_url,
                quirks_mode,
            ));
            return self.create_from_shared_initial_contents(shared_contents, shared_lock);
        }

        let stylesheet = self.create_with_parsed(
            css_text,
            base_url,
            quirks_mode,
            allow_import_rules,
            shared_lock,
            parsed_stylesheet,
        );
        self.cache_initial_contents(key, &stylesheet);
        stylesheet
    }

    fn cached_initial_contents(
        &self,
        key: &StylesheetContentsCacheKey,
    ) -> Option<StdArc<SharedStylesheetContents>> {
        let contents = self
            .initial_contents_cache
            .borrow()
            .get(key)
            .and_then(StdWeak::upgrade);
        if contents.is_none() {
            self.initial_contents_cache.borrow_mut().remove(key);
        }
        contents
    }

    fn cache_initial_contents(&self, key: StylesheetContentsCacheKey, stylesheet: &LiveStylesheet) {
        if !stylesheet.initial_contents_can_be_shared() {
            return;
        }

        let mut cache = self.initial_contents_cache.borrow_mut();
        if cache.len() >= Self::MAX_INLINE_CONTENTS_CACHE_ENTRIES {
            cache.retain(|_, contents| contents.strong_count() != 0);
        }
        if cache.len() < Self::MAX_INLINE_CONTENTS_CACHE_ENTRIES {
            let shared_contents = stylesheet.share_initial_contents();
            cache.insert(key, StdArc::downgrade(&shared_contents));
        }
    }

    pub(crate) fn create_linked_resource_template_with_shared_initial_contents(
        &self,
        css_text: &str,
        base_url: url::Url,
        quirks_mode: QuirksMode,
        shared_lock: SharedRwLock,
        parsed_stylesheet: Option<&StylesheetImportParsedResponse>,
    ) -> LiveStylesheetRef {
        self.create_with_shared_initial_contents(
            css_text,
            base_url,
            quirks_mode,
            AllowImportRules::Yes,
            shared_lock,
            parsed_stylesheet,
        )
    }

    pub(crate) fn create_from_shared_initial_contents(
        &self,
        shared_contents: StdArc<SharedStylesheetContents>,
        shared_lock: SharedRwLock,
    ) -> LiveStylesheetRef {
        let id = self.allocate_id();
        let media = ServoArc::new(shared_lock.wrap(MediaList::empty()));
        let stylesheet = Rc::new(LiveStylesheet::from_shared_initial_contents(
            id,
            shared_lock,
            shared_contents,
            media,
            LiveStylesheetRuntimeStateKind::Cascade,
        ));
        self.entries
            .borrow_mut()
            .insert(id, Rc::downgrade(&stylesheet));
        stylesheet
    }

    pub(crate) fn create_from_parsed_stylesheet(
        &self,
        parsed_stylesheet: &ServoArc<Stylesheet>,
        base_url: url::Url,
        quirks_mode: QuirksMode,
        allow_import_rules: AllowImportRules,
    ) -> LiveStylesheetRef {
        let shared_lock = parsed_stylesheet.shared_lock.clone();
        let (contents, media) = {
            let guard = shared_lock.read();
            (
                parsed_stylesheet
                    .contents(&guard)
                    .deep_clone(&shared_lock, None, &guard),
                parsed_stylesheet.media.read_with(&guard).clone(),
            )
        };
        let stylesheet = ServoArc::new(Stylesheet {
            contents: shared_lock.wrap(contents),
            shared_lock: shared_lock.clone(),
            media: ServoArc::new(shared_lock.wrap(media)),
            disabled: AtomicBool::new(false),
        });
        let id = self.allocate_id();
        let stylesheet = Rc::new(LiveStylesheet::from_stylesheet(
            id,
            stylesheet,
            base_url,
            quirks_mode,
            allow_import_rules,
            LiveStylesheetRuntimeStateKind::Cascade,
            None,
            None,
        ));
        self.entries
            .borrow_mut()
            .insert(id, Rc::downgrade(&stylesheet));
        stylesheet
    }

    pub(crate) fn get(&self, id: StylesheetId) -> Option<LiveStylesheetRef> {
        let stylesheet = self.entries.borrow().get(&id)?.upgrade();
        if stylesheet.is_none() {
            self.entries.borrow_mut().remove(&id);
        }
        stylesheet
    }

    #[cfg(test)]
    pub(crate) fn install_import_response(
        &self,
        parent_id: StylesheetId,
        expected_contents_revision: u64,
        edge_id: StylesheetImportEdgeId,
        css_text: &str,
        response_url: url::Url,
        successful: bool,
        origin_clean: bool,
    ) -> Option<LiveStylesheetRef> {
        self.install_import_with_response(
            parent_id,
            expected_contents_revision,
            edge_id,
            &LiveStylesheetImportResponse {
                request_url: response_url.clone(),
                response_url,
                css_text: css_text.to_owned(),
                parsed_stylesheet: None,
                successful,
                origin_clean,
                import_options: None,
            },
        )
    }

    fn install_import_with_response(
        &self,
        parent_id: StylesheetId,
        expected_contents_revision: u64,
        edge_id: StylesheetImportEdgeId,
        response: &LiveStylesheetImportResponse,
    ) -> Option<LiveStylesheetRef> {
        let parent = self.get(parent_id)?;
        if parent.contents_revision() != expected_contents_revision {
            return None;
        }
        let media = parent.import_edge_media(edge_id)?;
        let id = self.allocate_id();
        let shared_lock = parent.stylesheet.shared_lock.clone();
        let (css_text, parsed_stylesheet) = if response.successful {
            (&*response.css_text, response.parsed_stylesheet.as_ref())
        } else {
            ("", None)
        };
        let key = (!css_text.is_empty()).then(|| {
            StylesheetContentsCacheKey::new(
                css_text,
                &response.response_url,
                parent.quirks_mode,
                AllowImportRules::Yes,
            )
        });
        let child = if let Some(contents) = key
            .as_ref()
            .and_then(|key| self.cached_initial_contents(key))
        {
            drop(LiveStylesheet::take_matching_parsed_stylesheet(
                parsed_stylesheet,
                &response.response_url,
                parent.quirks_mode,
            ));
            LiveStylesheet::from_shared_initial_contents(
                id,
                shared_lock,
                contents,
                media,
                LiveStylesheetRuntimeStateKind::IndependentCssom,
            )
        } else {
            let child = LiveStylesheet::parse_with_media(
                id,
                css_text,
                response.response_url.clone(),
                parent.quirks_mode,
                AllowImportRules::Yes,
                shared_lock,
                media,
                LiveStylesheetRuntimeStateKind::IndependentCssom,
                parsed_stylesheet,
            );
            if let Some(key) = key {
                self.cache_initial_contents(key, &child);
            }
            child
        };
        let child = Rc::new(child);
        child.set_origin_clean(response.origin_clean);
        child.set_import_options(response.import_options.clone().unwrap_or_else(|| {
            crate::stylesheet_blocking::StylesheetFetchOptions::for_import(
                child.base_url().clone(),
                None,
            )
        }));
        self.entries.borrow_mut().insert(id, Rc::downgrade(&child));
        if !parent.install_import_child(edge_id, child.clone(), response.successful) {
            self.entries.borrow_mut().remove(&id);
            return None;
        }
        Some(child)
    }

    pub(crate) fn install_import_graph<'response>(
        &self,
        root_id: StylesheetId,
        expected_contents_revision: u64,
        expected_import_generation: u64,
        response_groups: impl IntoIterator<
            Item = (
                Option<StylesheetImportRuleId>,
                &'response [LiveStylesheetImportResponse],
            ),
        >,
        root_resource_url: Option<&url::Url>,
    ) -> Option<bool> {
        let root = self.get(root_id)?;
        if root.contents_revision() != expected_contents_revision
            || root.import_generation() != expected_import_generation
        {
            return None;
        }
        let mut ancestors = HashSet::new();
        if let Some(url) = root_resource_url {
            // Both the original resource URL and the response's parser base
            // identify an external ancestor, including redirects and fragments.
            ancestors.insert(import_url_identity(url));
            ancestors.insert(import_url_identity(root.base_url()));
        }
        let mut responses_by_rule = HashMap::<_, HashMap<_, _>>::new();
        for (rule, responses) in response_groups {
            let by_url = responses_by_rule.entry(rule).or_default();
            for response in responses {
                by_url
                    .entry(import_url_identity(&response.request_url))
                    .or_insert(response);
            }
        }
        let mut data_expansions = 0;
        Some(
            self.install_import_graph_for_stylesheet(
                &root,
                &responses_by_rule,
                &ancestors,
                &mut data_expansions,
                root.import_options()
                    .and_then(|options| options.document_referrer_policy().map(str::to_owned))
                    .as_deref(),
            ),
        )
    }

    fn install_import_graph_for_stylesheet(
        &self,
        parent: &LiveStylesheetRef,
        responses_by_rule: &HashMap<
            Option<StylesheetImportRuleId>,
            HashMap<url::Url, &LiveStylesheetImportResponse>,
        >,
        ancestors: &HashSet<url::Url>,
        data_expansions: &mut usize,
        document_referrer_policy: Option<&str>,
    ) -> bool {
        enum ImportGraphTraversal {
            Visit {
                stylesheet: LiveStylesheetRef,
                ancestor_identities: Option<(url::Url, url::Url)>,
                response_rule: Option<StylesheetImportRuleId>,
            },
            Leave {
                inserted_ancestor_identities: [Option<url::Url>; 2],
            },
        }

        let mut active_ancestors = ancestors.clone();
        let mut traversal = vec![ImportGraphTraversal::Visit {
            stylesheet: parent.clone(),
            ancestor_identities: None,
            response_rule: None,
        }];
        let mut all_successful = true;

        while let Some(step) = traversal.pop() {
            let (parent, inserted_ancestor_identities, response_rule) = match step {
                ImportGraphTraversal::Leave {
                    inserted_ancestor_identities,
                } => {
                    for identity in inserted_ancestor_identities.into_iter().flatten() {
                        active_ancestors.remove(&identity);
                    }
                    continue;
                }
                ImportGraphTraversal::Visit {
                    stylesheet,
                    ancestor_identities,
                    response_rule,
                } => {
                    let mut inserted_ancestor_identities = [None, None];
                    if let Some((request_identity, response_identity)) = ancestor_identities {
                        if active_ancestors.insert(request_identity.clone()) {
                            inserted_ancestor_identities[0] = Some(request_identity);
                        }
                        if active_ancestors.insert(response_identity.clone()) {
                            inserted_ancestor_identities[1] = Some(response_identity);
                        }
                    }
                    (stylesheet, inserted_ancestor_identities, response_rule)
                }
            };
            traversal.push(ImportGraphTraversal::Leave {
                inserted_ancestor_identities,
            });

            // A CSSOM insertion owns its subtree's responses. Ordinary
            // descendants inherit that selection until another live rule
            // explicitly provides its own group.
            let response_rule_for_edge = |edge_id: StylesheetImportEdgeId| {
                let rule = edge_id.in_stylesheet(parent.id());
                if responses_by_rule.contains_key(&Some(rule)) {
                    Some(rule)
                } else {
                    response_rule
                }
            };
            for request in parent.pending_import_requests() {
                let request_identity = import_url_identity(&request.url);
                if active_ancestors.contains(&request_identity) {
                    all_successful = false;
                    let _ = self.install_import_with_response(
                        parent.id(),
                        parent.contents_revision(),
                        request.edge_id,
                        &LiveStylesheetImportResponse {
                            request_url: request.url.clone(),
                            response_url: request.url,
                            css_text: String::new(),
                            parsed_stylesheet: None,
                            successful: false,
                            origin_clean: true,
                            import_options: None,
                        },
                    );
                    continue;
                }

                let group = response_rule_for_edge(request.edge_id);
                let response = if let Some(response) = responses_by_rule
                    .get(&group)
                    .and_then(|by_url| by_url.get(&request_identity))
                {
                    // An explicitly refused data: import must not be decoded
                    // again after the fetch graph has applied Document policy.
                    Cow::Borrowed(*response)
                } else if request.url.scheme() == "data" {
                    *data_expansions = data_expansions.saturating_add(1);
                    let environment_encoding = request.import_options.as_ref().and_then(
                        crate::stylesheet_blocking::StylesheetFetchOptions::environment_encoding,
                    );
                    let decoded = (*data_expansions <= MAX_DATA_STYLESHEET_IMPORT_EXPANSIONS)
                        .then(|| decode_data_stylesheet(&request.url, environment_encoding))
                        .flatten();
                    Cow::Owned(match decoded {
                        Some((css_text, encoding)) => LiveStylesheetImportResponse {
                            request_url: request.url.clone(),
                            response_url: request.url.clone(),
                            css_text,
                            parsed_stylesheet: None,
                            successful: true,
                            origin_clean: true,

                            import_options: Some(
                                crate::stylesheet_blocking::StylesheetFetchOptions::for_import(
                                    request.url.clone(),
                                    document_referrer_policy.map(str::to_owned),
                                )
                                .with_document_referrer_policy(
                                    document_referrer_policy.map(str::to_owned),
                                )
                                .with_environment_encoding(Some(encoding.to_owned())),
                            ),
                        },
                        None => LiveStylesheetImportResponse {
                            request_url: request.url.clone(),
                            response_url: request.url.clone(),
                            css_text: String::new(),
                            parsed_stylesheet: None,
                            successful: false,
                            import_options: None,
                            origin_clean: true,
                        },
                    })
                } else {
                    Cow::Owned(LiveStylesheetImportResponse {
                        request_url: request.url.clone(),
                        response_url: request.url.clone(),
                        css_text: String::new(),
                        parsed_stylesheet: None,
                        successful: false,
                        origin_clean: false,
                        import_options: None,
                    })
                };
                all_successful &= response.successful;
                if self
                    .install_import_with_response(
                        parent.id(),
                        parent.contents_revision(),
                        request.edge_id,
                        response.as_ref(),
                    )
                    .is_none()
                {
                    all_successful = false;
                }
            }

            let mut children = Vec::new();
            for (request_url, child, state, edge_id) in parent.loaded_import_children() {
                let successful = matches!(
                    state,
                    LiveStylesheetImportState::Loaded { successful: true }
                );
                all_successful &= successful;
                if successful {
                    children.push((request_url, child, edge_id));
                }
            }
            for (request_url, child, edge_id) in children.into_iter().rev() {
                let child_base_url = import_url_identity(child.base_url());
                traversal.push(ImportGraphTraversal::Visit {
                    stylesheet: child,
                    ancestor_identities: Some((import_url_identity(&request_url), child_base_url)),
                    response_rule: response_rule_for_edge(edge_id),
                });
            }
        }
        all_successful
    }

    pub(crate) fn imported_stylesheet_for_rule_wrapper(
        &self,
        id: StylesheetRuleWrapperLeaseId,
        expected_stylesheet_id: StylesheetId,
    ) -> Option<LiveStylesheetRef> {
        let lease = self
            .rule_wrapper_leases
            .borrow()
            .get(&id)
            .and_then(RcWeak::upgrade);
        let Some(lease) = lease else {
            self.rule_wrapper_leases.borrow_mut().remove(&id);
            return None;
        };
        let import_rule = {
            let binding = lease.borrow();
            let binding = binding.as_ref()?;
            if binding.stylesheet_id != Some(expected_stylesheet_id) {
                return None;
            }
            match &binding.rule {
                NativeStylesheetRule::Css(CssRule::Import(rule)) => rule.clone(),
                _ => return None,
            }
        };
        self.get(expected_stylesheet_id)?
            .imported_child_for_rule(&import_rule)
    }

    fn allocate_id(&self) -> StylesheetId {
        loop {
            let id = self
                .next_id
                .get()
                .checked_add(1)
                .expect("live stylesheet id space exhausted");
            self.next_id.set(if id == u64::MAX { 0 } else { id });
            let id = StylesheetId(id);
            if !self.entries.borrow().contains_key(&id) {
                return id;
            }
        }
    }

    pub(crate) fn create_wrapper_lease(
        &self,
        stylesheet: LiveStylesheetRef,
    ) -> (StylesheetWrapperLeaseId, StylesheetWrapperLease) {
        self.wrapper_leases
            .borrow_mut()
            .retain(|_, lease| lease.strong_count() != 0);
        let id = self.allocate_wrapper_lease_id();
        let lease = Rc::new(RefCell::new(Some(stylesheet)));
        self.wrapper_leases
            .borrow_mut()
            .insert(id, Rc::downgrade(&lease));
        (id, lease)
    }

    pub(crate) fn replace_wrapper_lease(
        &self,
        id: StylesheetWrapperLeaseId,
        stylesheet: Option<LiveStylesheetRef>,
    ) -> bool {
        let lease = self
            .wrapper_leases
            .borrow()
            .get(&id)
            .and_then(RcWeak::upgrade);
        let Some(lease) = lease else {
            self.wrapper_leases.borrow_mut().remove(&id);
            return false;
        };
        *lease.borrow_mut() = stylesheet;
        true
    }

    fn allocate_wrapper_lease_id(&self) -> StylesheetWrapperLeaseId {
        loop {
            let id = self
                .next_wrapper_lease_id
                .get()
                .checked_add(1)
                .expect("live stylesheet wrapper-lease id space exhausted");
            self.next_wrapper_lease_id
                .set(if id == u64::MAX { 0 } else { id });
            let id = StylesheetWrapperLeaseId(id);
            if !self.wrapper_leases.borrow().contains_key(&id) {
                return id;
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn bind_rule_wrapper(
        &self,
        existing_id: Option<StylesheetRuleWrapperLeaseId>,
        stylesheet: &LiveStylesheetRef,
        path: Vec<usize>,
    ) -> Option<(
        StylesheetRuleWrapperLeaseId,
        Option<StylesheetRuleWrapperLease>,
    )> {
        self.retain_rule_wrapper(existing_id, stylesheet.rule_binding_at_path(path)?)
    }

    pub(crate) fn retain_rule_wrapper(
        &self,
        existing_id: Option<StylesheetRuleWrapperLeaseId>,
        binding: StylesheetRuleWrapperBinding,
    ) -> Option<(
        StylesheetRuleWrapperLeaseId,
        Option<StylesheetRuleWrapperLease>,
    )> {
        let owner = match binding.stylesheet_id {
            Some(id) => Some(self.get(id)?),
            None if binding.is_isolated() => None,
            None => return None,
        };
        let (id, lease, created) = self.register_rule_wrapper(existing_id, binding);
        if let Some(owner) = owner {
            owner.track_rule_wrapper_lease(id, &lease);
        }
        Some((id, created.then_some(lease)))
    }

    fn register_rule_wrapper(
        &self,
        existing_id: Option<StylesheetRuleWrapperLeaseId>,
        binding: StylesheetRuleWrapperBinding,
    ) -> (
        StylesheetRuleWrapperLeaseId,
        StylesheetRuleWrapperLease,
        bool,
    ) {
        if let Some(id) = existing_id {
            let lease = self
                .rule_wrapper_leases
                .borrow()
                .get(&id)
                .and_then(RcWeak::upgrade);
            if let Some(lease) = lease {
                *lease.borrow_mut() = Some(binding);
                return (id, lease, false);
            }
            self.rule_wrapper_leases.borrow_mut().remove(&id);
        }
        if self.next_rule_wrapper_lease_id.get().is_multiple_of(256) {
            self.rule_wrapper_leases
                .borrow_mut()
                .retain(|_, lease| lease.strong_count() != 0);
        }
        let id = self.allocate_rule_wrapper_lease_id();
        let lease = Rc::new(RefCell::new(Some(binding)));
        self.rule_wrapper_leases
            .borrow_mut()
            .insert(id, Rc::downgrade(&lease));
        (id, lease, true)
    }

    #[cfg(test)]
    pub(crate) fn rule_wrapper_binding(
        &self,
        id: StylesheetRuleWrapperLeaseId,
    ) -> Option<StylesheetRuleWrapperBinding> {
        let lease = self
            .rule_wrapper_leases
            .borrow()
            .get(&id)
            .and_then(RcWeak::upgrade);
        let Some(lease) = lease else {
            self.rule_wrapper_leases.borrow_mut().remove(&id);
            return None;
        };
        lease.borrow().as_ref().cloned()
    }

    #[cfg(test)]
    pub(crate) fn release_rule_wrapper(&self, id: StylesheetRuleWrapperLeaseId) -> bool {
        let lease = self
            .rule_wrapper_leases
            .borrow_mut()
            .remove(&id)
            .and_then(|lease| lease.upgrade());
        lease.is_some_and(|lease| lease.borrow_mut().take().is_some())
    }

    #[cfg(test)]
    pub(crate) fn retained_rule_wrapper_for_detach(
        &self,
        id: StylesheetRuleWrapperLeaseId,
    ) -> Option<StylesheetRuleWrapperBinding> {
        self.with_rule_wrapper(id, Clone::clone)
    }

    pub(crate) fn with_rule_wrapper<R>(
        &self,
        id: StylesheetRuleWrapperLeaseId,
        read: impl FnOnce(&StylesheetRuleWrapperBinding) -> R,
    ) -> Option<R> {
        let lease = self
            .rule_wrapper_leases
            .borrow()
            .get(&id)
            .and_then(RcWeak::upgrade);
        let Some(lease) = lease else {
            self.rule_wrapper_leases.borrow_mut().remove(&id);
            return None;
        };
        lease.borrow().as_ref().map(read)
    }

    #[cfg(test)]
    pub(crate) fn retained_rule_wrapper_snapshot_for_detach(
        &self,
        id: StylesheetRuleWrapperLeaseId,
    ) -> Option<CssRuleSnapshot> {
        Some(self.retained_rule_wrapper_for_detach(id)?.snapshot())
    }

    pub(crate) fn with_attached_rule_wrapper<R>(
        &self,
        id: StylesheetRuleWrapperLeaseId,
        expected_stylesheet_id: StylesheetId,
        read: impl FnOnce(&StylesheetRuleWrapperBinding) -> R,
    ) -> Option<R> {
        self.with_rule_wrapper(id, |binding| {
            (binding.stylesheet_id == Some(expected_stylesheet_id)).then(|| read(binding))
        })?
    }

    pub(crate) fn attached_rule_wrapper_path(
        &self,
        id: StylesheetRuleWrapperLeaseId,
        expected_stylesheet_id: StylesheetId,
    ) -> Option<Vec<usize>> {
        self.with_attached_rule_wrapper(id, expected_stylesheet_id, |binding| binding.path.clone())
    }

    fn allocate_rule_wrapper_lease_id(&self) -> StylesheetRuleWrapperLeaseId {
        loop {
            let id = self
                .next_rule_wrapper_lease_id
                .get()
                .saturating_add(1)
                .max(1);
            self.next_rule_wrapper_lease_id
                .set(if id == u64::MAX { 0 } else { id });
            let id = StylesheetRuleWrapperLeaseId(id);
            if !self.rule_wrapper_leases.borrow().contains_key(&id) {
                return id;
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn live_entry_count_for_test(&self) -> usize {
        self.entries
            .borrow_mut()
            .retain(|_, stylesheet| stylesheet.strong_count() != 0);
        self.entries.borrow().len()
    }
}
