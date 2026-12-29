//! Per-connection selections over a space's accepted panel and kind bindings. Pure: callers
//! reconcile source changes in order and consume reports before operating on the ready turn.

use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;
use std::fmt;
use std::mem;
use std::sync::Arc;

use serde_json::{json, Value};

use super::canonical::canonical_json;
use super::effects::ConnectionId;
use super::kinds::{resolve_selection_kinds, Kind, KindRecord, SelectionKinds};
use super::panel_store::{DetailMembership, PanelApiError, PanelStore, SelectionIncarnation};
use super::records::{RecordType, RecordTypeRegistry, Schema, SchemaError, SchemaRoot, Violation};
use super::scheduler::{Scheduler, SelectionContext, TurnToken};
use super::trust::ManifestRead;
use crate::model::{EventSource, PluginPanelFile, Provenance, SpaceId};
use crate::ports::TrustState;

/// What the window a detail gesture was made in showed then. Which tab of a tile shows is each
/// window's own, so only the gesture can say it. What it doesn't name isn't narrowed.
#[derive(Debug, Clone, Default)]
pub(crate) struct WindowShows {
    layout_tab: Option<String>,
    panels: Option<Vec<String>>,
}

impl WindowShows {
    pub(crate) fn new(layout_tab: Option<String>, panels: Option<Vec<String>>) -> Self {
        Self { layout_tab, panels }
    }

    /// A named tab that the layout doesn't have holds no detail panel.
    fn has_tab(&self, tab: &str) -> bool {
        self.layout_tab.as_deref().is_none_or(|named| tab == named)
    }

    fn has_panel(&self, panel: &str) -> bool {
        self.panels
            .as_ref()
            .is_none_or(|shown| shown.iter().any(|named| named == panel))
    }
}

/// The inclusive byte limit on one selection value's canonical JSON.
pub const SELECTION_VALUE_MAX_BYTES: usize = 4_096;

/// A parsed non-null value, compared by its canonical JSON rather than by `Value` equality.
#[derive(Debug, Clone)]
pub struct NonNullSelectionValue {
    value: Value,
    canonical: String,
}

impl NonNullSelectionValue {
    /// Null is a clear sentinel, not a value. Validation belongs to the ready space turn.
    pub fn from_json(value: Value) -> Option<Self> {
        if value.is_null() {
            return None;
        }
        Some(Self {
            canonical: canonical_json(&value),
            value,
        })
    }

    pub fn json(&self) -> &Value {
        &self.value
    }

    pub fn canonical(&self) -> &str {
        &self.canonical
    }
}

impl PartialEq for NonNullSelectionValue {
    fn eq(&self, other: &Self) -> bool {
        self.canonical == other.canonical
    }
}

impl Eq for NonNullSelectionValue {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SelectionOperation {
    Gesture(Option<NonNullSelectionValue>),
    Cleared { expected: NonNullSelectionValue },
    Restore(NonNullSelectionValue),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SelectionOutcome {
    Applied {
        value_changed: bool,
        selected: Option<SelectedEvent>,
    },
    IgnoredEmpty,
    IgnoredStale,
    IgnoredOccupied,
    Refused(SelectionRefusal),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SelectionRefusal {
    NoSetter,
    Disagrees { key: String },
    TooLarge { bytes: usize, limit: usize },
    InvalidSchema(Violation),
}

impl fmt::Display for SelectionRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoSetter => f.write_str("no panel in this space sets the key"),
            Self::Disagrees { key } => {
                write!(
                    f,
                    "the space already has a kind that sets {key} with another schema"
                )
            }
            Self::TooLarge { bytes, limit } => {
                write!(
                    f,
                    "the selection is {bytes} bytes of canonical JSON; the limit is {limit}"
                )
            }
            Self::InvalidSchema(violation) => {
                write!(
                    f,
                    "the selection at {} {}",
                    violation.pointer, violation.message
                )
            }
        }
    }
}

impl std::error::Error for SelectionRefusal {}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SelectionView {
    pub follows: Vec<String>,
    pub values: BTreeMap<String, NonNullSelectionValue>,
    pub last: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectionViewError {
    NotVisible,
    StaleRevision { current: u64 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotLoaded;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClearReason {
    LastSetterLost,
    AgreementLost,
    AgreedSchemaChanged,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefKey {
    Issue,
    PullRequest,
}

impl RefKey {
    pub(crate) fn selection_key(self) -> &'static str {
        match self {
            Self::Issue => "selected_issue",
            Self::PullRequest => "selected_pr",
        }
    }

    fn of_setter(kind: &Kind) -> Option<Self> {
        if kind.selection()?.value() != Some("/ref") {
            return None;
        }
        match kind.record() {
            KindRecord::Registry(RecordType::Issue) => Some(Self::Issue),
            KindRecord::Registry(RecordType::PullRequest) => Some(Self::PullRequest),
            _ => None,
        }
    }

    fn topic(self) -> &'static str {
        match self {
            Self::Issue => "issue.selected",
            Self::PullRequest => "pull_request.selected",
        }
    }
}

/// A descriptor for S3 to append, without an allocated time or sequence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectedEvent {
    pub topic: &'static str,
    pub space: SpaceId,
    pub source: EventSource,
    pub provenance: Provenance,
    pub cause: Option<Infallible>,
    pub v: u32,
    pub payload: Value,
}

impl SelectedEvent {
    fn new(
        ref_key: RefKey,
        connection: ConnectionId,
        space: &SpaceId,
        key: &str,
        value: Option<&NonNullSelectionValue>,
        provenance: Provenance,
    ) -> Self {
        Self {
            topic: ref_key.topic(),
            space: space.clone(),
            source: EventSource::Client {
                connection: connection.0,
            },
            provenance,
            cause: None,
            v: 1,
            payload: json!({ "key": key, "value": value.map(NonNullSelectionValue::json) }),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutomaticClear {
    pub connection: ConnectionId,
    pub space: SpaceId,
    pub key: String,
    pub previous_value: NonNullSelectionValue,
    pub previous_ref_key: Option<RefKey>,
    pub reason: ClearReason,
}

impl AutomaticClear {
    pub fn selected_event(&self) -> Option<SelectedEvent> {
        Some(SelectedEvent::new(
            self.previous_ref_key?,
            self.connection,
            &self.space,
            &self.key,
            None,
            Provenance::Automatic,
        ))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SelectionInitError {
    Registry(&'static SchemaError),
    MissingRefSchema(RecordType),
    DifferentRefSchemas,
    TextSchema(SchemaError),
}

impl fmt::Display for SelectionInitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Registry(error) => write!(f, "couldn't load the record schemas: {error}"),
            Self::MissingRefSchema(record) => write!(f, "{} has no Ref schema", record.name()),
            Self::DifferentRefSchemas => {
                f.write_str("the issue and pull request Ref schemas differ")
            }
            Self::TextSchema(error) => write!(f, "couldn't load the text schema: {error}"),
        }
    }
}

impl std::error::Error for SelectionInitError {}

struct PanelFacts {
    incarnation: SelectionIncarnation,
    revision: u64,
    visible: bool,
    kinds: SelectionKinds,
}

impl PanelFacts {
    fn follows(&self) -> Vec<String> {
        let mut seen = BTreeSet::new();
        self.kinds
            .explicit_reads()
            .filter_map(|kind| kind.selection()?.sets())
            .chain(self.kinds.default_read())
            .chain(self.kinds.page_loads())
            .filter(|key| seen.insert(*key))
            .map(str::to_owned)
            .collect()
    }
}

/// What a key's values are checked against.
#[derive(Clone)]
enum KeySchema {
    /// The `selection.schema` of this kind, which has one.
    Kind(Arc<Kind>),
    /// A page's key that no kind gives a schema.
    Text(Arc<Schema>),
}

impl KeySchema {
    fn get(&self) -> Option<&Schema> {
        match self {
            Self::Kind(kind) => kind.selection()?.schema(),
            Self::Text(schema) => Some(schema),
        }
    }
}

/// What sets a key: a panel through the kind it fills, or a panel's own page.
#[derive(Clone)]
enum Setter {
    Kind(Arc<Kind>),
    Page(KeySchema),
}

impl Setter {
    fn schema(&self) -> Option<&Schema> {
        match self {
            Self::Kind(kind) => kind.selection()?.schema(),
            Self::Page(schema) => schema.get(),
        }
    }
}

/// A page's value for a key that no kind gives a schema: 1 to 1,024 characters. A pattern, since
/// `maxLength` counts bytes.
const PAGE_TEXT: &str = "(?s)^.{1,1024}$";

enum KeyFacts {
    NoSetter,
    Disagrees,
    Agreed {
        setter: Setter,
        agreement: Agreement,
    },
}

#[derive(Clone)]
struct Agreement {
    canonical_schema: String,
    ref_key: Option<RefKey>,
}

impl Agreement {
    fn invalidation(&self, next: Option<&KeyFacts>) -> Option<ClearReason> {
        match next {
            None | Some(KeyFacts::NoSetter) => Some(ClearReason::LastSetterLost),
            Some(KeyFacts::Disagrees) => Some(ClearReason::AgreementLost),
            Some(KeyFacts::Agreed { agreement, .. }) => (self.canonical_schema
                != agreement.canonical_schema)
                .then_some(ClearReason::AgreedSchemaChanged),
        }
    }
}

impl KeyFacts {
    fn validate(&self, key: &str, value: &NonNullSelectionValue) -> Result<(), SelectionRefusal> {
        let setter = match self {
            Self::NoSetter => return Err(SelectionRefusal::NoSetter),
            Self::Disagrees => {
                return Err(SelectionRefusal::Disagrees {
                    key: key.to_owned(),
                })
            }
            Self::Agreed { setter, .. } => setter,
        };
        let schema = setter.schema().ok_or(SelectionRefusal::NoSetter)?;
        check_value(schema, value.json(), value.canonical.len())
    }

    fn ref_key(&self) -> Option<RefKey> {
        match self {
            Self::Agreed { agreement, .. } => agreement.ref_key,
            _ => None,
        }
    }
}

fn check_value(schema: &Schema, value: &Value, bytes: usize) -> Result<(), SelectionRefusal> {
    if bytes > SELECTION_VALUE_MAX_BYTES {
        return Err(SelectionRefusal::TooLarge {
            bytes,
            limit: SELECTION_VALUE_MAX_BYTES,
        });
    }
    schema
        .validate(value)
        .map_err(SelectionRefusal::InvalidSchema)
}

struct Contributions {
    schema: KeySchema,
    canonical_schema: String,
    disagrees: bool,
    setter: Option<Setter>,
    ref_key: Option<RefKey>,
}

impl Contributions {
    fn new(schema: KeySchema, canonical_schema: String) -> Self {
        Self {
            schema,
            canonical_schema,
            disagrees: false,
            setter: None,
            ref_key: None,
        }
    }
}

/// What the kinds of the space's panels agree on, and then what its pages add: a page never makes
/// a key disagree, and sets one only by the schema the kinds agreed on.
fn reduce<'a>(
    panels: &'a BTreeMap<String, PanelFacts>,
    ref_schema: &str,
    text: &Arc<Schema>,
) -> BTreeMap<&'a str, KeyFacts> {
    let mut keys: BTreeMap<&str, Contributions> = BTreeMap::new();
    for panel in panels.values() {
        let fill = panel.kinds.filled().into_iter().map(|kind| (kind, true));
        let reads = panel.kinds.explicit_reads().map(|kind| (kind, false));
        for (kind, setter) in fill.chain(reads) {
            let Some((key, schema)) = kind
                .selection()
                .and_then(|s| Some((s.sets()?, s.schema()?)))
            else {
                continue;
            };
            let canonical = canonical_json(schema.json());
            let contributions = keys.entry(key).or_insert_with(|| {
                Contributions::new(KeySchema::Kind(Arc::clone(kind)), canonical.clone())
            });
            if setter {
                let ref_key = RefKey::of_setter(kind);
                if contributions.setter.is_none() {
                    contributions.setter = Some(Setter::Kind(Arc::clone(kind)));
                    contributions.ref_key = ref_key;
                } else if contributions.ref_key != ref_key {
                    contributions.ref_key = None;
                }
            }
            contributions.disagrees |= contributions.canonical_schema != canonical;
        }
    }
    let selects = panels.values().flat_map(|panel| panel.kinds.page_selects());
    for (key, own) in selects {
        let own = own.and_then(|kind| {
            let schema = canonical_json(kind.selection()?.schema()?.json());
            Some((KeySchema::Kind(Arc::clone(kind)), schema))
        });
        if let Some(agreed) = keys.get_mut(key) {
            let differs = own.is_some_and(|(_, schema)| schema != agreed.canonical_schema);
            if agreed.setter.is_none() && !agreed.disagrees && !differs {
                agreed.setter = Some(Setter::Page(agreed.schema.clone()));
            }
            continue;
        }
        let (schema, canonical) = own.unwrap_or_else(|| {
            let canonical = canonical_json(text.json());
            (KeySchema::Text(Arc::clone(text)), canonical)
        });
        let mut contributions = Contributions::new(schema.clone(), canonical);
        contributions.setter = Some(Setter::Page(schema));
        keys.insert(key, contributions);
    }
    keys.into_iter()
        .map(|(key, facts)| {
            let binding = match (facts.setter, facts.disagrees) {
                (None, _) => KeyFacts::NoSetter,
                (Some(_), true) => KeyFacts::Disagrees,
                (Some(setter), false) => KeyFacts::Agreed {
                    setter,
                    agreement: Agreement {
                        ref_key: (facts.canonical_schema == ref_schema)
                            .then_some(facts.ref_key)
                            .flatten(),
                        canonical_schema: facts.canonical_schema,
                    },
                },
            };
            (key, binding)
        })
        .collect()
}

struct HeldValue {
    value: NonNullSelectionValue,
    rank: Option<u64>,
}

#[derive(Default)]
struct ClientSelection {
    gestures: u64,
    values: BTreeMap<String, HeldValue>,
}

#[derive(Default)]
struct SpaceSelection {
    panels: BTreeMap<String, PanelFacts>,
    connections: ConnectionSelections,
}

#[derive(Default)]
struct ConnectionSelections {
    agreed: BTreeMap<String, Agreement>,
    clients: BTreeMap<ConnectionId, ClientSelection>,
}

impl ConnectionSelections {
    fn replace_keys(
        &mut self,
        space: &SpaceId,
        keys: &BTreeMap<&str, KeyFacts>,
    ) -> Vec<AutomaticClear> {
        let previous = mem::take(&mut self.agreed);
        let excluded: Vec<_> = previous
            .iter()
            .filter_map(|(key, agreement)| {
                let reason = agreement.invalidation(keys.get(key.as_str()))?;
                Some((key, reason, agreement.ref_key))
            })
            .collect();
        self.agreed = keys
            .iter()
            .filter_map(|(&key, facts)| match facts {
                KeyFacts::Agreed { agreement, .. } => Some((key.to_owned(), agreement.clone())),
                _ => None,
            })
            .collect();
        let mut reports = Vec::new();
        if !excluded.is_empty() {
            for (&connection, client) in &mut self.clients {
                for &(key, reason, previous_ref_key) in &excluded {
                    if let Some(held) = client.values.remove(key) {
                        reports.push(AutomaticClear {
                            connection,
                            space: space.clone(),
                            key: key.clone(),
                            previous_value: held.value,
                            previous_ref_key,
                            reason,
                        });
                    }
                }
            }
        }
        reports
    }
}

pub struct SelectionStore {
    spaces: BTreeMap<SpaceId, SpaceSelection>,
    ref_schema: String,
    /// What a page's key takes that no kind gives a schema: a short text.
    text: Arc<Schema>,
}

impl SelectionStore {
    pub(crate) fn agrees_on_starter_ref(&self, space: &SpaceId, kind: RefKey) -> bool {
        self.spaces
            .get(space)
            .and_then(|state| state.connections.agreed.get(kind.selection_key()))
            .is_some_and(|agreed| agreed.ref_key == Some(kind))
    }

    pub(crate) fn canonical_ref_setter(
        &self,
        space: &SpaceId,
        id: &str,
        revision: u64,
        kind: &Kind,
        key: &str,
    ) -> bool {
        let Some(state) = self.spaces.get(space) else {
            return false;
        };
        let Some(fact) = state.panels.get(id) else {
            return false;
        };
        fact.visible
            && fact.revision == revision
            && fact
                .kinds
                .filled()
                .is_some_and(|fill| fill.kind_hash() == kind.kind_hash())
            && state
                .connections
                .agreed
                .get(key)
                .is_some_and(|agreed| agreed.canonical_schema == self.ref_schema)
            && kind.selection().is_some_and(|setter| {
                setter.sets() == Some(key)
                    && setter.value() == Some("/ref")
                    && setter
                        .schema()
                        .is_some_and(|schema| canonical_json(schema.json()) == self.ref_schema)
            })
    }

    pub(crate) fn detail_context(
        &self,
        space: &SpaceId,
        conn: ConnectionId,
        reads: &[String],
    ) -> SelectionContext {
        let Some(client) = self
            .spaces
            .get(space)
            .and_then(|state| state.connections.clients.get(&conn))
        else {
            return SelectionContext::default();
        };
        let values = reads
            .iter()
            .filter_map(|key| Some((key, client.values.get(key)?)));
        let last = values
            .clone()
            .filter_map(|(key, held)| Some((held.rank?, key)))
            .max_by_key(|(rank, _)| *rank)
            .map(|(_, key)| key.clone());
        let state = values
            .map(|(key, held)| (key.clone(), held.value.json().clone()))
            .collect();
        SelectionContext { state, last }
    }

    /// Fold what the clicking window shows of the authoritative tree, preferring a definite match over an indeterminate member irrespective of layout order.
    pub(crate) fn detail_pin(
        &self,
        space: &SpaceId,
        key: &str,
        layout: &crate::model::SpaceLayout,
        panels: &PanelStore,
        compatible: impl Fn(&str) -> Option<bool>,
        window: &WindowShows,
    ) -> Option<bool> {
        use crate::model::SplitNode;
        let state = self.spaces.get(space)?;
        let mut unknown = false;
        let mut nodes: Vec<&SplitNode> = layout
            .tabs
            .iter()
            .filter(|tab| window.has_tab(tab.id.as_str()))
            .map(|tab| &tab.root)
            .collect();
        while let Some(node) = nodes.pop() {
            match node {
                SplitNode::Split(split) => nodes.extend([split.a.as_ref(), split.b.as_ref()]),
                SplitNode::Tile(tile) => {
                    let shown = |panel: &&crate::model::PanelId| window.has_panel(panel.as_str());
                    for panel in tile.panels.iter().filter(shown) {
                        let (incarnation, revision) =
                            match panels.detail_membership(space, panel.as_str()) {
                                DetailMembership::Member(incarnation, revision) => {
                                    (incarnation, revision)
                                }
                                DetailMembership::Pending => {
                                    unknown = true;
                                    continue;
                                }
                                DetailMembership::Excluded => continue,
                            };
                        match state
                            .panels
                            .get(panel.as_str())
                            .filter(|fact| {
                                fact.visible
                                    && fact.incarnation == incarnation
                                    && fact.revision == revision
                            })
                            .and_then(|fact| {
                                let follows = fact.kinds.follows_as_detail(key);
                                if follows == Some(false) {
                                    return follows;
                                }
                                match compatible(panel.as_str()) {
                                    Some(false) => Some(false),
                                    Some(true) => follows,
                                    None => None,
                                }
                            }) {
                            Some(true) => return Some(true),
                            Some(false) => {}
                            None => unknown = true,
                        }
                    }
                }
            }
        }
        (!unknown).then_some(false)
    }

    /// A new member has no last-good bindings of its own. Compare each resolved candidate
    /// slot against every accepted member slot, including hidden provisional removals.
    pub fn check_create(
        &self,
        space: &SpaceId,
        file: &PluginPanelFile,
        scheduler: &Scheduler,
    ) -> Result<(), PanelApiError> {
        let Some((lock, trust, index)) = scheduler.selection_create_inputs(space, file)? else {
            return Ok(());
        };
        let accepted = self
            .spaces
            .get(space)
            .ok_or(PanelApiError::SelectionLoading)?;
        let mut candidate = SelectionKinds::default();
        if !matches!(trust.state, TrustState::Invalid(_)) {
            resolve_selection_kinds(
                &mut candidate,
                &file.reference,
                &space.0,
                &trust.plugins,
                lock.as_ref(),
                index,
            );
        }
        let slots = |kinds: &SelectionKinds| {
            kinds
                .filled()
                .into_iter()
                .chain(kinds.explicit_reads())
                .filter_map(|kind| {
                    let selection = kind.selection()?;
                    Some((
                        selection.sets()?.to_owned(),
                        canonical_json(selection.schema()?.json()),
                    ))
                })
                .collect::<Vec<_>>()
        };
        let mut touched: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for (key, schema) in slots(&candidate) {
            touched.entry(key).or_default().insert(schema);
        }
        for member in accepted.panels.values() {
            for (key, schema) in slots(&member.kinds) {
                if let Some(schemas) = touched.get_mut(&key) {
                    schemas.insert(schema);
                }
            }
        }
        if let Some((key, _)) = touched.iter().find(|(_, schemas)| schemas.len() > 1) {
            return Err(PanelApiError::InvalidPluginField {
                field: "plugin",
                why: SelectionRefusal::Disagrees { key: key.clone() }.to_string(),
            });
        }
        Ok(())
    }

    pub fn new() -> Result<Self, SelectionInitError> {
        let registry = RecordTypeRegistry::shipped().map_err(SelectionInitError::Registry)?;
        let schema = |record| {
            registry
                .schema(record)
                .json()
                .pointer("/properties/ref")
                .map(canonical_json)
                .ok_or(SelectionInitError::MissingRefSchema(record))
        };
        let ref_schema = schema(RecordType::Issue)?;
        if ref_schema != schema(RecordType::PullRequest)? {
            return Err(SelectionInitError::DifferentRefSchemas);
        }
        let text = json!({"type": "string", "pattern": PAGE_TEXT});
        let text = Schema::from_value_limited(text, SchemaRoot::Any)
            .map_err(SelectionInitError::TextSchema)?;
        Ok(Self {
            spaces: BTreeMap::new(),
            ref_schema,
            text: Arc::new(text),
        })
    }

    /// Reconcile after each accepted source change, before acting on another change. The
    /// returned turn fences both sources; stage reports for both consumers before using it.
    pub fn reconcile<'a>(
        &'a mut self,
        space: &'a SpaceId,
        panels: &'a PanelStore,
        scheduler: &'a Scheduler,
    ) -> (Vec<AutomaticClear>, Result<SelectionTurn<'a>, NotLoaded>) {
        let (Some(inventory), Some((lock, trust, index))) = (
            panels.selection_inventory(space),
            scheduler.selection_inputs(space),
        ) else {
            return (Vec::new(), Err(NotLoaded));
        };
        let state = self.spaces.entry(space.clone()).or_default();
        let mut previous = mem::take(&mut state.panels);
        for member in inventory {
            let mut facts = previous
                .remove(member.id)
                .filter(|old| old.incarnation == member.incarnation)
                .unwrap_or(PanelFacts {
                    incarnation: member.incarnation,
                    revision: member.revision,
                    visible: member.visible,
                    kinds: SelectionKinds::default(),
                });
            facts.revision = member.revision;
            facts.visible = member.visible;
            if !matches!(trust.state, TrustState::Invalid(_)) {
                resolve_selection_kinds(
                    &mut facts.kinds,
                    member.reference,
                    &space.0,
                    &trust.plugins,
                    lock.as_ref(),
                    index,
                );
            }
            state.panels.insert(member.id.to_owned(), facts);
        }
        let keys = reduce(&state.panels, &self.ref_schema, &self.text);
        let reports = state.connections.replace_keys(space, &keys);
        (
            reports,
            Ok(SelectionTurn {
                space,
                panels: &state.panels,
                keys,
                clients: &mut state.connections.clients,
                _panels: panels,
                _scheduler: scheduler,
            }),
        )
    }

    /// Teardown needs no ready turn and never produces reports.
    pub fn disconnect(&mut self, connection: ConnectionId) {
        for state in self.spaces.values_mut() {
            state.connections.clients.remove(&connection);
        }
    }

    /// Starts a serialized S2 turn. Mark the scheduler before a panel-store-only mutation
    /// too, if that mutation precedes this call. Seal after the last intake, then commit
    /// immediately, before acting on any other source change.
    pub fn scheduling_turn<'a>(
        &'a mut self,
        space: &'a SpaceId,
        panels: &'a PanelStore,
        scheduler: &'a mut Scheduler,
    ) -> Option<SchedulingSelectionTurn<'a>> {
        let token = scheduler.mark_selection_dirty(space)?;
        let (reports, ready) = self.reconcile(space, panels, scheduler);
        let ready = ready.ok();
        let mut emptied = BTreeMap::new();
        if let Some(turn) = &ready {
            for report in &reports {
                turn.record_empty(report.connection, &report.key, &mut emptied);
            }
        }
        Some(SchedulingSelectionTurn {
            token,
            ready,
            reports,
            scheduler,
            emptied,
        })
    }

    /// Teardown removes view authority immediately, without waiting for a ready turn.
    pub fn disconnect_scheduling(&mut self, scheduler: &mut Scheduler, connection: ConnectionId) {
        scheduler.disconnect_selection(connection);
        self.disconnect(connection);
    }
}

/// The owned S1 handoff. Only a turn borrowing both sources can seal one.
#[derive(Clone)]
pub struct SelectionBatch {
    pub(super) token: TurnToken,
    pub(super) projection: Option<Projection>,
    pub(super) reports: Vec<AutomaticClear>,
}

impl SelectionBatch {
    #[cfg(feature = "test-support")]
    pub fn turn_number(&self) -> u64 {
        self.token.number()
    }
}

#[derive(Clone)]
pub(super) struct Projection {
    pub panels: BTreeMap<String, ProjectedPanel>,
    pub bindings: SelectionBindings,
}

#[derive(Clone)]
pub(super) struct ProjectedPanel {
    pub incarnation: SelectionIncarnation,
    pub revision: u64,
    pub follows: Vec<String>,
    pub clients: BTreeMap<ConnectionId, SelectionContext>,
    pub emptied: BTreeSet<ConnectionId>,
    explicit_reads: BTreeMap<String, (String, String)>,
}

impl ProjectedPanel {
    pub(super) fn agrees(&self, reads: &[ManifestRead]) -> bool {
        reads.iter().all(|read| match read {
            ManifestRead::Default { key } => !self.explicit_reads.contains_key(key),
            ManifestRead::Reference {
                key, value, schema, ..
            } => self
                .explicit_reads
                .get(key)
                .is_some_and(|(pointer, canonical)| {
                    pointer == value && *canonical == canonical_json(schema)
                }),
        })
    }
}

#[derive(Clone)]
pub(super) struct SelectionBindings(BTreeMap<String, (Setter, Option<RefKey>)>);

impl SelectionBindings {
    pub(super) fn agrees_on_starter_ref(&self, kind: RefKey) -> bool {
        self.0
            .get(kind.selection_key())
            .is_some_and(|(_, agreed)| *agreed == Some(kind))
    }

    /// `unselected` says whether nothing selected is an input too, as it is for a page.
    pub(super) fn validate(
        &self,
        follows: &[String],
        state: BTreeMap<String, Value>,
        last: Option<String>,
        unselected: bool,
    ) -> Option<SelectionContext> {
        if (state.is_empty() && !unselected)
            || last.as_ref().is_some_and(|key| !state.contains_key(key))
        {
            return None;
        }
        for (key, value) in &state {
            if value.is_null() || !follows.contains(key) {
                return None;
            }
            let schema = self.0.get(key)?.0.schema()?;
            check_value(schema, value, canonical_json(value).len()).ok()?;
        }
        Some(SelectionContext { state, last })
    }
}

pub struct SchedulingSelectionTurn<'a> {
    token: TurnToken,
    ready: Option<SelectionTurn<'a>>,
    reports: Vec<AutomaticClear>,
    scheduler: &'a Scheduler,
    emptied: BTreeMap<String, BTreeSet<ConnectionId>>,
}

impl SchedulingSelectionTurn<'_> {
    /// The actual post-operation slot, including ignored restores and conditional clears.
    pub fn held_value(
        &self,
        connection: ConnectionId,
        key: &str,
    ) -> Option<&NonNullSelectionValue> {
        self.ready
            .as_ref()?
            .clients
            .get(&connection)?
            .values
            .get(key)
            .map(|held| &held.value)
    }

    /// Unknown connections and not-loaded spaces cannot accept input.
    pub fn apply(
        &mut self,
        connection: ConnectionId,
        key: &str,
        operation: SelectionOperation,
    ) -> Option<SelectionOutcome> {
        if !self.scheduler.selection_connected(connection) {
            return None;
        }
        let clearing = matches!(
            &operation,
            SelectionOperation::Gesture(None) | SelectionOperation::Cleared { .. }
        );
        let turn = self.ready.as_mut()?;
        let outcome = turn.apply(connection, key, operation);
        if clearing
            && matches!(
                &outcome,
                SelectionOutcome::Applied {
                    value_changed: true,
                    ..
                }
            )
        {
            turn.record_empty(connection, key, &mut self.emptied);
        }
        Some(outcome)
    }

    pub fn seal(self) -> SelectionBatch {
        let projection = self.ready.map(|turn| Projection {
            panels: turn
                .panels
                .iter()
                .filter(|(_, panel)| panel.visible)
                .map(|(id, panel)| {
                    let follows = panel.follows();
                    let clients = self
                        .scheduler
                        .selection_connections()
                        .map(|connection| {
                            let (values, last) = turn.held(connection, &follows);
                            let state = values
                                .into_iter()
                                .map(|(key, value)| (key, value.value))
                                .collect();
                            (connection, SelectionContext { state, last })
                        })
                        .collect();
                    (
                        id.clone(),
                        ProjectedPanel {
                            incarnation: panel.incarnation,
                            revision: panel.revision,
                            follows,
                            clients,
                            emptied: self.emptied.get(id).cloned().unwrap_or_default(),
                            explicit_reads: panel
                                .kinds
                                .explicit_reads()
                                .filter_map(|kind| {
                                    let selection = kind.selection()?;
                                    Some((
                                        selection.sets()?.to_owned(),
                                        (
                                            selection.value()?.to_owned(),
                                            canonical_json(selection.schema()?.json()),
                                        ),
                                    ))
                                })
                                .collect(),
                        },
                    )
                })
                .collect(),
            bindings: SelectionBindings(
                turn.keys
                    .iter()
                    .filter_map(|(&key, facts)| match facts {
                        KeyFacts::Agreed {
                            setter, agreement, ..
                        } => Some((key.to_owned(), (setter.clone(), agreement.ref_key))),
                        _ => None,
                    })
                    .collect(),
            ),
        });
        SelectionBatch {
            token: self.token,
            projection,
            reports: self.reports,
        }
    }
}

/// Intake and projections for one space against the same accepted source state.
pub struct SelectionTurn<'a> {
    space: &'a SpaceId,
    panels: &'a BTreeMap<String, PanelFacts>,
    keys: BTreeMap<&'a str, KeyFacts>,
    clients: &'a mut BTreeMap<ConnectionId, ClientSelection>,
    _panels: &'a PanelStore,
    _scheduler: &'a Scheduler,
}

impl SelectionTurn<'_> {
    pub fn apply(
        &mut self,
        connection: ConnectionId,
        key: &str,
        operation: SelectionOperation,
    ) -> SelectionOutcome {
        let Some(binding) = self.keys.get(key) else {
            return SelectionOutcome::Refused(SelectionRefusal::NoSetter);
        };
        if matches!(binding, KeyFacts::NoSetter) {
            return SelectionOutcome::Refused(SelectionRefusal::NoSetter);
        }
        let client = self.clients.get(&connection);
        let current = client
            .and_then(|client| client.values.get(key))
            .map(|held| &held.value);
        let (value, provenance) = match operation {
            SelectionOperation::Gesture(value) => (value, Some(Provenance::Gesture)),
            SelectionOperation::Cleared { expected } => match current {
                None => return SelectionOutcome::IgnoredEmpty,
                Some(current) if current != &expected => return SelectionOutcome::IgnoredStale,
                Some(_) => (None, Some(Provenance::Automatic)),
            },
            SelectionOperation::Restore(_) if current.is_some() => {
                return SelectionOutcome::IgnoredOccupied;
            }
            SelectionOperation::Restore(value) => (Some(value), None),
        };
        if let Some(value) = &value {
            if let Err(refusal) = binding.validate(key, value) {
                return SelectionOutcome::Refused(refusal);
            }
        }
        let rank = if provenance == Some(Provenance::Gesture) {
            let Some(next) = client.map_or(0, |client| client.gestures).checked_add(1) else {
                // This connection cannot rank another gesture.
                return SelectionOutcome::IgnoredStale;
            };
            Some(next)
        } else {
            None
        };
        let value_changed = current != value.as_ref();
        let selected = match (value_changed, binding.ref_key(), provenance) {
            (true, Some(ref_key), Some(provenance)) => Some(SelectedEvent::new(
                ref_key,
                connection,
                self.space,
                key,
                value.as_ref(),
                provenance,
            )),
            _ => None,
        };
        let client = self.clients.entry(connection).or_default();
        if let Some(rank) = rank {
            client.gestures = rank;
        }
        if let Some(value) = value {
            client
                .values
                .insert(key.to_owned(), HeldValue { value, rank });
        } else {
            client.values.remove(key);
        }
        SelectionOutcome::Applied {
            value_changed,
            selected,
        }
    }

    pub fn view(
        &self,
        connection: ConnectionId,
        panel: &str,
        revision: u64,
    ) -> Result<SelectionView, SelectionViewError> {
        let panel = self
            .panels
            .get(panel)
            .filter(|panel| panel.visible)
            .ok_or(SelectionViewError::NotVisible)?;
        if panel.revision != revision {
            return Err(SelectionViewError::StaleRevision {
                current: panel.revision,
            });
        }
        let follows = panel.follows();
        let (values, last) = self.held(connection, &follows);
        Ok(SelectionView {
            follows,
            values,
            last,
        })
    }

    fn held(
        &self,
        connection: ConnectionId,
        follows: &[String],
    ) -> (BTreeMap<String, NonNullSelectionValue>, Option<String>) {
        let mut values = BTreeMap::new();
        let mut latest = None;
        if let Some(client) = self.clients.get(&connection) {
            for key in follows {
                if let Some(held) = client.values.get(key) {
                    if let Some(rank) = held.rank {
                        if latest.as_ref().is_none_or(|(previous, _)| rank > *previous) {
                            latest = Some((rank, key.clone()));
                        }
                    }
                    values.insert(key.clone(), held.value.clone());
                }
            }
        }
        (values, latest.map(|(_, key)| key))
    }

    fn record_empty(
        &self,
        connection: ConnectionId,
        cleared_key: &str,
        emptied: &mut BTreeMap<String, BTreeSet<ConnectionId>>,
    ) {
        let client = self.clients.get(&connection);
        for (id, panel) in self.panels.iter().filter(|(_, panel)| panel.visible) {
            let follows = panel.follows();
            if follows.iter().any(|key| key == cleared_key)
                && !follows
                    .iter()
                    .any(|key| client.is_some_and(|client| client.values.contains_key(key)))
            {
                emptied.entry(id.clone()).or_default().insert(connection);
            }
        }
    }
}
