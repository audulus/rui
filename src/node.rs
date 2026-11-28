//! The tree of nodes that stores per-view data, and the `Context` methods that walk and edit it.

use crate::*;
use std::any::{Any, TypeId};

/// Everything the `Context` stores for one view: one node of the tree that mirrors the views.
/// Nodes live in an arena (`Context::nodes`) and are addressed by `ViewId`.
pub(crate) struct Node {
    /// The generation of the slot. Never zero; it changes when the node is freed, so the ids
    /// of freed nodes go stale.
    generation: u32,

    /// Is the slot in use?
    live: bool,

    /// The parent node, or `ViewId::default()` for the root.
    parent: ViewId,

    /// Identifies the node among its parent's children: the child index for stacks and
    /// modifiers, the hashed key for list items. Used to rebuild paths for tests.
    label: u64,

    /// Child nodes, indexed by slot.
    children: Vec<ViewId>,

    /// The slot of the node among its parent's children, for a list item: its index in the
    /// list as of the last `sync_keyed_children`.
    slot: u32,

    /// The number of writes to states at or under this node.
    writes_under: u64,

    /// What a list keeps about its items, for a node whose children are matched to keys.
    list: Option<Box<ListNode>>,

    /// Type of the view owning the node, where it can change (children of `any_view`).
    tid: Option<TypeId>,

    /// Layout information.
    pub(crate) layout: LayoutBox,

    /// Has layout been set? For snapshot tests.
    #[cfg(test)]
    has_layout: bool,

    /// User state created by `state`.
    pub(crate) state: Option<Box<dyn Any>>,

    /// The write generation (`Context::write_gen`) of the last write to `state`, or 0.
    pub(crate) state_gen: u64,

    /// The latest write generation of any state at or under this node. Writing a state raises
    /// this on the node and all its ancestors, so a walk can tell in one check that nothing
    /// under a node changed.
    subtree_gen: u64,

    /// The size a `state` view computed in its last layout, kept while nothing it depends on
    /// changes.
    layout_cache: Option<LayoutCache>,

    /// The accessibility node id a `state` view returned from its last `access`, kept while
    /// nothing it depends on changes.
    access_cache: Option<AccessCache>,

    /// Has an `anim` view been seen at or under this node? Set once and never cleared, which
    /// can only make the `Event::Anim` pass visit more than it needs to.
    has_anim: bool,
}

/// What a list's node keeps, so that walking a long list costs nothing per item that didn't
/// change.
#[derive(Default)]
struct ListNode {
    /// The key of each child as of the last `sync_keyed_children`, kept together so that
    /// checking the keys doesn't visit every child node.
    keys: Vec<u64>,
    /// Do two items share a key, and so a node?
    duplicates: bool,
    /// `Context::write_gen` and the node's `writes_under` at the last `sync_keyed_children`.
    synced_gen: u64,
    synced_writes: u64,
    /// The generation of the layout of the enclosing `memo_on` view, and the node's
    /// `writes_under`, when the list was last synced in one (see `Context::memo_keeps_keys`).
    memo_synced: Option<(u64, u64)>,
    /// The items with a write under them, with the generation of the write, oldest first, as
    /// many as `WRITTEN_ITEMS`.
    written: Vec<(u64, ViewId)>,
    /// The generation of a write that didn't fit in `written`: every item may have one since.
    overflow_gen: u64,
    /// The list's last layout.
    layout: Option<ListLayout>,
    /// How many items, from the first, have been laid out, or `None` before the first layout,
    /// when every item counts; a vertical list lays out only as far down as has been shown.
    measured: Option<usize>,
    /// The height of the items laid out, the list's size with the others estimated, and the
    /// size proposed to the list at its last layout.
    measured_height: f32,
    size: LocalSize,
    proposed: LocalSize,
    /// How far down from its top the list was asked to lay out its items, by drawing.
    want: f32,
}

/// What a vertical list knows of its extent (see `Context::list_extent`).
#[derive(Default, Clone, Copy)]
pub(crate) struct ListExtent {
    pub(crate) height: f32,
    pub(crate) size: LocalSize,
    pub(crate) proposed: LocalSize,
    pub(crate) want: f32,
}

/// Do `keys` agree with `kept` at up to 64 places spread over them, and at both ends? A cheap
/// check, for debug builds, that a long list's keys didn't change unseen.
fn sampled_keys_equal(kept: &[u64], key_at: impl Fn(usize) -> u64) -> bool {
    let n = kept.len();
    let step = (n / 64).max(1);
    (0..n)
        .step_by(step)
        .chain(n.checked_sub(1))
        .all(|i| kept[i] == key_at(i))
}

/// How many written items a list keeps track of between layouts; beyond that it looks at them
/// all.
const WRITTEN_ITEMS: usize = 256;

/// A list's last layout and what it depends on, besides its items.
pub(crate) struct ListLayout {
    /// `Context::write_gen` when the layout started.
    pub(crate) stamp: u64,
    /// The node's `writes_under` when the layout started.
    pub(crate) writes: u64,
    /// States read while laying out its items, outside them.
    pub(crate) foreign: Box<[ViewId]>,
    pub(crate) proposed: LocalSize,
    pub(crate) size: LocalSize,
}

/// The last input of a `memo_on` view, kept in its node's `state`.
pub(crate) struct MemoInput {
    value: Box<dyn Any>,
    /// The address of the function that builds the view: two with the same view type share
    /// the node, as the branches of an `if` do.
    func: usize,
    /// `Context::write_gen` when the input last changed.
    changed: u64,
    /// `Context::write_gen` and the node's `writes_under` when its last layout started, if
    /// it was laid out with this input.
    laid_out: Option<(u64, u64)>,
}

/// What `Context::leave_memo` restores when a walk leaves a `memo_on` view.
pub(crate) struct MemoBefore {
    ancestor_gen: u64,
    bound: ViewId,
    reads: usize,
    laying_out: bool,
}

/// What a `state` view's layout depends on, and the size it computed.
struct LayoutCache {
    /// `Context::write_gen` when the layout started.
    stamp: u64,
    /// States read outside the view's ancestors and subtree.
    foreign: Box<[ViewId]>,
    /// The proposed size.
    proposed: LocalSize,
    size: LocalSize,
}

struct AccessCache {
    /// `Context::write_gen` when the walk started.
    stamp: u64,
    /// States read outside the view's ancestors and subtree.
    foreign: Box<[ViewId]>,
    id: Option<accesskit::NodeId>,
}

impl Node {
    pub(crate) fn new(generation: u32, parent: ViewId, label: u64) -> Self {
        Self {
            generation,
            live: true,
            parent,
            label,
            children: vec![],
            slot: 0,
            writes_under: 0,
            list: None,
            tid: None,
            layout: LayoutBox::default(),
            #[cfg(test)]
            has_layout: false,
            state: None,
            state_gen: 0,
            subtree_gen: 0,
            layout_cache: None,
            access_cache: None,
            has_anim: false,
        }
    }
}

impl Context {
    /// The id of the root view: what to pass to the root view's `DynView` methods when driving
    /// them directly, as for rendering offscreen.
    pub fn root_id(&self) -> ViewId {
        ViewId {
            index: 0,
            generation: self.nodes[0].generation,
        }
    }

    /// Does `id` refer to a node that hasn't been freed?
    pub(crate) fn is_live(&self, id: ViewId) -> bool {
        self.nodes
            .get(id.index as usize)
            .is_some_and(|node| node.live && node.generation == id.generation)
    }

    pub(crate) fn node(&self, id: ViewId) -> &Node {
        let node = &self.nodes[id.index as usize];
        assert!(
            node.live && node.generation == id.generation,
            "rui: a view id or state handle refers to a view that no longer exists"
        );
        node
    }

    pub(crate) fn node_mut(&mut self, id: ViewId) -> &mut Node {
        let node = &mut self.nodes[id.index as usize];
        assert!(
            node.live && node.generation == id.generation,
            "rui: a view id or state handle refers to a view that no longer exists"
        );
        node
    }

    /// Creates a child of `parent` with the given label.
    fn alloc(&mut self, parent: ViewId, label: u64) -> ViewId {
        if let Some(index) = self.free.pop() {
            let node = &mut self.nodes[index as usize];
            let generation = node.generation;
            *node = Node::new(generation, parent, label);
            ViewId { index, generation }
        } else {
            let index = self.nodes.len() as u32;
            self.nodes.push(Node::new(1, parent, label));
            ViewId {
                index,
                generation: 1,
            }
        }
    }

    /// Frees a node and everything under it. Ids of freed nodes go stale.
    fn free_subtree(&mut self, id: ViewId) {
        if !self.is_live(id) {
            // Already freed, as for a key that appears twice in a list.
            return;
        }

        // Release what the view held: nothing would match its id again, so a touch would
        // block other drags with that pointer, and the focus would go nowhere.
        for touch in &mut self.touches {
            if *touch == id {
                *touch = ViewId::default();
                // Only a drag holds the grab, and only while it holds a touch.
                self.grab_cursor = false;
            }
        }
        if self.focused_id == Some(id) {
            self.focused_id = None;
        }

        let node = &mut self.nodes[id.index as usize];
        let children = std::mem::take(&mut node.children);
        node.live = false;
        node.state = None;
        node.generation = node.generation.wrapping_add(1).max(1);
        self.free.push(id.index);
        for child in children {
            self.free_subtree(child);
        }
    }

    /// Returns child `slot` of `parent`, creating it the first time.
    pub(crate) fn child(&mut self, parent: ViewId, slot: usize) -> ViewId {
        if let Some(&child) = self.node(parent).children.get(slot)
            && !child.is_default()
        {
            return child;
        }
        let child = self.alloc(parent, slot as u64);
        let children = &mut self.node_mut(parent).children;
        if children.len() <= slot {
            children.resize(slot + 1, ViewId::default());
        }
        children[slot] = child;
        child
    }

    /// The slot of `parent` that holds `id`, if `id` is a child of `parent`: `hint` when it
    /// still holds `id`, else found by looking through the children.
    pub(crate) fn child_index(&self, parent: ViewId, id: ViewId, hint: usize) -> Option<usize> {
        let children = &self.node(parent).children;
        if children.get(hint) == Some(&id) {
            return Some(hint);
        }
        children.iter().position(|c| *c == id)
    }

    /// Returns child `slot` of `parent`, freeing any other children, as for the branch
    /// `cond` shows.
    pub(crate) fn sole_child(&mut self, parent: ViewId, slot: usize) -> ViewId {
        let others: Vec<ViewId> = self
            .node(parent)
            .children
            .iter()
            .enumerate()
            .filter(|(i, c)| *i != slot && !c.is_default())
            .map(|(_, c)| *c)
            .collect();
        if !others.is_empty() {
            for other in others {
                self.free_subtree(other);
            }
            for (i, c) in self.node_mut(parent).children.iter_mut().enumerate() {
                if i != slot {
                    *c = ViewId::default();
                }
            }
        }
        self.child(parent, slot)
    }

    /// Returns the only child of `parent`, for a view of type `tid`. If the child was made for a
    /// view of another type, it is freed and made again, so state doesn't carry over to an
    /// unrelated view.
    pub(crate) fn typed_child(&mut self, parent: ViewId, tid: TypeId) -> ViewId {
        if let Some(&child) = self.node(parent).children.first()
            && !child.is_default()
        {
            if self.node(child).tid == Some(tid) {
                return child;
            }
            self.free_subtree(child);
        }
        let child = self.alloc(parent, 0);
        self.node_mut(child).tid = Some(tid);
        let children = &mut self.node_mut(parent).children;
        children.clear();
        children.push(child);
        child
    }

    /// Matches the children of `parent` to a list's keys, so that afterwards child `i` (see
    /// `child`) is the node for `keys[i]`. Nodes of keys that persist are kept, wherever they
    /// moved; nodes of keys that are gone are freed. Equal keys share a node.
    ///
    /// The keys aren't looked at when their number is the same and every write since the last
    /// call was to a state under the list, in its items: views are built from the states, so
    /// the keys are too, and the views around a list don't read the states in its items
    /// (`invalidate_all` covers anything else the keys depend on). Walking a long list then
    /// costs nothing per key.
    ///
    /// `key_at(i)` is `keys`' item `i`, for checking a few keys in debug builds.
    pub(crate) fn sync_keyed_children<I>(
        &mut self,
        parent: ViewId,
        keys: I,
        key_at: impl Fn(usize) -> u64,
    ) where
        I: ExactSizeIterator<Item = u64> + Clone,
    {
        // Fast paths: only the items were written, or the keys are unchanged.
        let write_gen = self.write_gen;
        let memo_stamp = self.memo_layout_stamp();
        {
            let node = self.node(parent);
            if let Some(list) = &node.list
                && node.children.len() == keys.len()
                && list.keys.len() == keys.len()
                && (write_gen - list.synced_gen == node.writes_under - list.synced_writes
                    || self.memo_keeps_keys(list, node.writes_under)
                    || list.keys.iter().copied().eq(keys.clone()))
            {
                // Keys that changed without a write outside the items would keep their items'
                // states in the wrong places; check some of them in debug builds.
                debug_assert!(
                    sampled_keys_equal(&list.keys, key_at),
                    "rui: a list's ids changed without a state write outside its items; \
                     call Context::invalidate_all after changing what views are built from"
                );
                let writes = node.writes_under;
                let list = self.node_mut(parent).list.as_mut().unwrap();
                list.synced_gen = write_gen;
                list.synced_writes = writes;
                if let Some(stamp) = memo_stamp {
                    list.memo_synced = Some((stamp, writes));
                }
                return;
            }
        }

        // Items keep their nodes by key. A new key gets its node when its item is first
        // reached (`list_child`), so a long list doesn't make a node for every item.
        let old = std::mem::take(&mut self.node_mut(parent).children);
        let mut by_key: std::collections::HashMap<u64, ViewId> = old
            .iter()
            .filter(|c| !c.is_default())
            .map(|c| (self.nodes[c.index as usize].label, *c))
            .collect();
        let mut first = std::collections::HashMap::<u64, usize>::with_capacity(keys.len());
        let mut children: Vec<ViewId> = Vec::with_capacity(keys.len());
        let mut new_keys = Vec::with_capacity(keys.len());
        let mut duplicates = false;
        for (i, key) in keys.enumerate() {
            new_keys.push(key);
            if let Some(&j) = first.get(&key) {
                // Equal keys share a node, made now.
                duplicates = true;
                if children[j].is_default() {
                    children[j] = self.alloc(parent, key);
                }
                children.push(children[j]);
            } else {
                first.insert(key, i);
                children.push(by_key.remove(&key).unwrap_or_default());
            }
        }
        for (_, gone) in by_key {
            self.free_subtree(gone);
        }
        for (i, c) in children.iter().enumerate() {
            if !c.is_default() {
                self.nodes[c.index as usize].slot = i as u32;
            }
        }
        let node = self.node_mut(parent);
        let writes = node.writes_under;
        node.children = children;
        let list = node.list.get_or_insert_with(Default::default);
        list.keys = new_keys;
        list.duplicates = duplicates;
        list.synced_gen = write_gen;
        list.synced_writes = writes;
        if let Some(stamp) = memo_stamp {
            list.memo_synced = Some((stamp, writes));
        }
        // The items moved: none is laid out where it is now.
        list.layout = None;
        if list.measured.is_some() {
            list.measured = Some(0);
            list.measured_height = 0.0;
            list.size = LocalSize::zero();
            list.want = 0.0;
        }
    }

    /// The slot of the node `id` among its list's items, as of the list's last sync: a hint
    /// for `child_index`.
    pub(crate) fn slot_of(&self, id: ViewId) -> usize {
        self.nodes[id.index as usize].slot as usize
    }

    /// The node of item `i` of the list at `parent`, made the first time the item is reached.
    pub(crate) fn list_child(&mut self, parent: ViewId, i: usize) -> ViewId {
        let node = self.node(parent);
        let child = node.children[i];
        if !child.is_default() {
            return child;
        }
        let key = node.list.as_ref().expect("rui: list not synced").keys[i];
        let child = self.alloc(parent, key);
        self.nodes[child.index as usize].slot = i as u32;
        self.node_mut(parent).children[i] = child;
        child
    }

    /// How many of the `n` items of the list at `id`, from the first, have been laid out.
    pub(crate) fn list_measured(&self, id: ViewId, n: usize) -> usize {
        self.node(id)
            .list
            .as_ref()
            .and_then(|l| l.measured)
            .map_or(n, |m| m.min(n))
    }

    /// What the list at `id` knows of its extent: the height of the items laid out, its size as
    /// of its last layout and the size proposed to it there, and how far down drawing asked it
    /// to lay out its items.
    pub(crate) fn list_extent(&self, id: ViewId) -> ListExtent {
        self.node(id)
            .list
            .as_ref()
            .map_or(ListExtent::default(), |l| ListExtent {
                height: l.measured_height,
                size: l.size,
                proposed: l.proposed,
                want: l.want,
            })
    }

    /// Records that the first `measured` items of the list at `id`, `height` tall, are laid
    /// out in a list of `size` that was proposed `proposed`.
    pub(crate) fn set_list_measured(
        &mut self,
        id: ViewId,
        measured: usize,
        height: f32,
        size: LocalSize,
        proposed: LocalSize,
    ) {
        if let Some(list) = self.node_mut(id).list.as_mut() {
            list.measured = Some(measured);
            list.measured_height = height;
            list.size = size;
            list.proposed = proposed;
        }
    }

    /// Asks the list at `id` to lay out its items `want` down from its top at its next layout,
    /// and makes that layout happen: the list's size changes as it learns the sizes of more
    /// items.
    pub(crate) fn grow_list(&mut self, id: ViewId, want: f32) {
        if let Some(list) = self.node_mut(id).list.as_mut() {
            list.want = list.want.max(want);
            list.layout = None;
        }
        self.mark_written(id);
        self.dirty = true;
    }

    /// The items of the list at `id` with a write under them after generation `since`, by
    /// slot, or `None` when that isn't known and any item may have one.
    pub(crate) fn written_items(&self, id: ViewId, since: u64) -> Option<Vec<usize>> {
        let node = self.node(id);
        let list = node.list.as_ref()?;
        if list.overflow_gen > since || list.duplicates {
            return None;
        }
        let mut slots = vec![];
        for &(stamp, item) in &list.written {
            if stamp <= since {
                continue;
            }
            if !self.is_live(item) {
                continue;
            }
            let slot = self.nodes[item.index as usize].slot as usize;
            if node.children.get(slot) != Some(&item) {
                return None;
            }
            // An item not laid out yet is laid out fresh when it is reached.
            if list.measured.is_some_and(|m| slot >= m) {
                continue;
            }
            slots.push(slot);
        }
        slots.sort_unstable();
        slots.dedup();
        Some(slots)
    }

    /// Forgets the written items of the list at `id` up to generation `upto`.
    pub(crate) fn forget_written(&mut self, id: ViewId, upto: u64) {
        if let Some(list) = self.node_mut(id).list.as_mut() {
            list.written.retain(|(stamp, _)| *stamp > upto);
        }
    }

    /// The last layout of the list at `id`.
    pub(crate) fn list_layout(&self, id: ViewId) -> Option<&ListLayout> {
        self.node(id).list.as_ref()?.layout.as_ref()
    }

    /// The number of writes to states at or under `id`.
    pub(crate) fn writes_under(&self, id: ViewId) -> u64 {
        self.node(id).writes_under
    }

    /// The generation the list at `id` was last laid out at, if every write since was to a
    /// state in its items, so that the views around it are as they were (see
    /// `sync_keyed_children`).
    pub(crate) fn list_laid_out_since_inner_writes(&self, id: ViewId) -> Option<u64> {
        let node = self.node(id);
        let layout = node.list.as_ref()?.layout.as_ref()?;
        (self.write_gen - layout.stamp == node.writes_under - layout.writes).then_some(layout.stamp)
    }

    pub(crate) fn store_list_layout(&mut self, id: ViewId, layout: ListLayout) {
        if let Some(list) = self.node_mut(id).list.as_mut() {
            list.layout = Some(layout);
        }
    }

    /// Is a list layout computed at generation `stamp` with `foreign` reads still valid for
    /// everything but its items: no enclosing `state` view and none of the `foreign` states
    /// written since, and nothing invalidated everything?
    pub(crate) fn list_layout_valid(&self, stamp: u64, foreign: &[ViewId]) -> bool {
        stamp >= self.floor_gen
            && self.ancestor_gen.get() <= stamp
            && foreign
                .iter()
                .all(|r| self.is_live(*r) && self.nodes[r.index as usize].state_gen <= stamp)
    }

    /// Records a write to the state of `id`: raises the state's generation and the subtree
    /// generations of `id` and all its ancestors.
    pub(crate) fn mark_written(&mut self, id: ViewId) {
        self.write_gen += 1;
        let stamp = self.write_gen;
        self.node_mut(id).state_gen = stamp;
        let mut node = id;
        let mut below = ViewId::default();
        while !node.is_default() {
            let n = &mut self.nodes[node.index as usize];
            n.subtree_gen = stamp;
            n.writes_under += 1;
            // A list learns which of its items was written.
            if !below.is_default()
                && let Some(list) = n.list.as_mut()
            {
                if list.written.len() < WRITTEN_ITEMS {
                    list.written.push((stamp, below));
                } else {
                    list.written.clear();
                    list.overflow_gen = stamp;
                }
            }
            below = node;
            node = n.parent;
        }
    }

    /// Has the state of `id` been written since the last update?
    pub(crate) fn is_dirty(&self, id: ViewId) -> bool {
        self.node(id).state_gen > self.clean_gen
    }

    /// Has any state at or under `id` been written since the last update?
    pub(crate) fn is_subtree_dirty(&self, id: ViewId) -> bool {
        self.node(id).subtree_gen > self.clean_gen
    }

    /// Makes every cached layout and accessibility result stale.
    ///
    /// Cached results follow the states a view depends on: those of its enclosing `state`
    /// views, those under it, and any other state it reads through the `Context`. Call this
    /// after changing anything else that views read while building, such as a value in a
    /// `RefCell` or a field of the `Context` like `key_mods`. rui calls it itself for a new
    /// window size or keyboard focus.
    pub fn invalidate_all(&mut self) {
        self.write_gen += 1;
        self.floor_gen = self.write_gen;
        self.set_dirty();
    }

    /// Is a result computed for `id` at generation `stamp` still valid: nothing under `id`, no
    /// enclosing `state` view, and none of the `foreign` states it read written since, and
    /// nothing invalidated everything?
    fn still_valid(&self, node: &Node, stamp: u64, foreign: &[ViewId]) -> bool {
        stamp >= self.floor_gen
            && node.subtree_gen <= stamp
            && self.ancestor_gen.get() <= stamp
            && foreign
                .iter()
                .all(|r| self.is_live(*r) && self.nodes[r.index as usize].state_gen <= stamp)
    }

    /// Were none of the states read so far in this walk, by the views around the one being
    /// laid out, written after generation `stamp`? Reads above the nearest enclosing `memo_on`
    /// don't count: what they read reaches the views under it only through its input.
    pub(crate) fn reads_unchanged_since(&self, stamp: u64) -> bool {
        self.reads
            .borrow()
            .iter()
            .skip(self.memo_reads)
            .all(|r| self.is_live(*r) && self.nodes[r.index as usize].state_gen <= stamp)
    }

    /// Starts recording the states read while the `state` view at `id` computes a result to
    /// cache. Returns what `end_reads` needs.
    pub(crate) fn begin_reads(&self) -> usize {
        self.reading.set(self.reading.get() + 1);
        self.reads.borrow().len()
    }

    /// Stops recording for the `state` view at `id`, returning the states read since
    /// `begin_reads` that are neither enclosing it (below the nearest `memo_on`) nor under it,
    /// whose writes the generations don't catch. The reads stay recorded for any enclosing
    /// `state` view.
    pub(crate) fn end_reads(&self, id: ViewId, start: usize) -> Box<[ViewId]> {
        let depth = self.reading.get() - 1;
        self.reading.set(depth);
        let mut reads = self.reads.borrow_mut();
        let mut foreign: Vec<ViewId> = reads[start..]
            .iter()
            .copied()
            .filter(|r| !self.encloses(*r, id) && !self.is_ancestor_or_self(id, *r))
            .collect();
        foreign.sort_by_key(|r| (r.index, r.generation));
        foreign.dedup();
        if depth == 0 {
            reads.clear();
        }
        foreign.into_boxed_slice()
    }

    /// Passes the foreign reads of a reused result on to the `state` views computing around it.
    pub(crate) fn reuse_reads(&self, foreign: &[ViewId]) {
        if self.reading.get() > 0 && !foreign.is_empty() {
            self.reads.borrow_mut().extend_from_slice(foreign);
        }
    }

    /// The child of `parent` that is `id` or one of its ancestors, or `None` when `id` isn't
    /// under `parent`.
    pub(crate) fn child_toward(&self, parent: ViewId, id: ViewId) -> Option<ViewId> {
        let mut node = id;
        while self.is_live(node) {
            let up = self.nodes[node.index as usize].parent;
            if up == parent {
                return Some(node);
            }
            node = up;
        }
        None
    }

    /// Is `a` the node `b` or one of its ancestors below the nearest enclosing `memo_on`,
    /// whose writes `ancestor_gen` catches during a walk?
    fn encloses(&self, a: ViewId, b: ViewId) -> bool {
        let mut node = b;
        while self.is_live(node) && node != self.memo_bound {
            if node == a {
                return true;
            }
            node = self.nodes[node.index as usize].parent;
        }
        false
    }

    /// Is `a` the node `b` or one of its ancestors?
    fn is_ancestor_or_self(&self, a: ViewId, b: ViewId) -> bool {
        let mut node = b;
        while self.is_live(node) {
            if node == a {
                return true;
            }
            node = self.nodes[node.index as usize].parent;
        }
        false
    }

    /// Enters the `state` view at `id` during a walk: the views under it depend on its state.
    /// Returns what `leave_state` needs to restore.
    pub(crate) fn enter_state(&mut self, id: ViewId) -> u64 {
        let before = self.ancestor_gen.get();
        self.ancestor_gen.set(before.max(self.node(id).state_gen));
        before
    }

    pub(crate) fn leave_state(&mut self, before: u64) {
        self.ancestor_gen.set(before);
    }

    /// Enters the `memo_on` view at `id` with `input`, built by the function at address `func`,
    /// during a walk. Its views depend only on `input`, `func` and the states read under it,
    /// not on what the enclosing views read: when `input` or `func` differs from the last one,
    /// the results cached under it go stale, and otherwise they stay valid whatever was written
    /// above. Returns what `leave_memo` needs to restore.
    pub(crate) fn enter_memo<T: Eq + Clone + 'static>(
        &mut self,
        id: ViewId,
        input: &T,
        func: usize,
    ) -> MemoBefore {
        let unchanged = self
            .node(id)
            .state
            .as_ref()
            .and_then(|s| s.downcast_ref::<MemoInput>())
            .filter(|last| last.func == func && last.value.downcast_ref() == Some(input))
            .map(|last| last.changed);
        let input_gen = match unchanged {
            Some(changed) => changed,
            None => {
                // The first input: nothing is cached under it yet. A new one: nothing is
                // written, but the results cached under it before this generation are stale,
                // and if this walk comes after the layout of an update, the next update has
                // to lay it out.
                if self.node(id).state.is_some() {
                    self.write_gen += 1;
                    self.set_dirty();
                }
                let changed = self.write_gen;
                self.node_mut(id).state = Some(Box::new(MemoInput {
                    value: Box::new(input.clone()),
                    func,
                    changed,
                    laid_out: None,
                }));
                changed
            }
        };
        let before = MemoBefore {
            ancestor_gen: self.ancestor_gen.get(),
            bound: self.memo_bound,
            reads: self.memo_reads,
            laying_out: self.memo_laying_out,
        };
        self.ancestor_gen.set(input_gen);
        self.memo_bound = id;
        self.memo_reads = self.reads.borrow().len();
        self.memo_laying_out = false;
        before
    }

    pub(crate) fn leave_memo(&mut self, before: MemoBefore) {
        self.ancestor_gen.set(before.ancestor_gen);
        self.memo_bound = before.bound;
        self.memo_reads = before.reads;
        self.memo_laying_out = before.laying_out;
    }

    /// Starts the layout of the `memo_on` view at `id`, entered with `enter_memo`, at
    /// generation `stamp`: the lists synced under it until `leave_memo` note that they were
    /// synced in this layout (see `memo_keeps_keys`).
    pub(crate) fn begin_memo_layout(&mut self, id: ViewId, stamp: u64) {
        let writes = self.node(id).writes_under;
        if let Some(memo) = self.memo_input_mut(id) {
            memo.laid_out = Some((stamp, writes));
            self.memo_laying_out = true;
        }
    }

    fn memo_input(&self, id: ViewId) -> Option<&MemoInput> {
        self.node(id).state.as_ref()?.downcast_ref()
    }

    fn memo_input_mut(&mut self, id: ViewId) -> Option<&mut MemoInput> {
        self.node_mut(id).state.as_mut()?.downcast_mut()
    }

    /// The write generation at which the input of the `memo_on` view at `id` last changed.
    pub(crate) fn memo_input_gen(&self, id: ViewId) -> u64 {
        self.memo_input(id).map_or(0, |m| m.changed)
    }

    /// The generation of the layout of the nearest enclosing `memo_on` view that this walk is
    /// in, if it is in one.
    fn memo_layout_stamp(&self) -> Option<u64> {
        if !self.memo_laying_out {
            return None;
        }
        self.memo_input(self.memo_bound)?
            .laid_out
            .map(|(stamp, _)| stamp)
    }

    /// Can the list `list`, with `writes` writes under it now, keep its keys because of the
    /// nearest enclosing `memo_on` view? Its views are built only from its input and the states
    /// read under it, so if none of those changed since its last layout, and every write under
    /// it since was in the list's items, its function built the same keys as then, which the
    /// list was synced to in that layout.
    fn memo_keeps_keys(&self, list: &ListNode, writes: u64) -> bool {
        let id = self.memo_bound;
        if id.is_default() || !self.is_live(id) {
            return false;
        }
        let node = self.node(id);
        let (Some(memo), Some(cache), Some((synced, synced_writes))) = (
            self.memo_input(id),
            node.layout_cache.as_ref(),
            list.memo_synced,
        ) else {
            return false;
        };
        let Some((stamp, memo_writes)) = memo.laid_out else {
            return false;
        };
        synced == stamp
            && cache.stamp == stamp
            && stamp >= self.floor_gen
            && memo.changed <= stamp
            && cache
                .foreign
                .iter()
                .all(|r| self.is_live(*r) && self.nodes[r.index as usize].state_gen <= stamp)
            && node.writes_under - memo_writes == writes - synced_writes
    }

    /// The size a `state` view at `id` computed for proposed size `proposed`, if it is still
    /// valid, so its layout can be skipped without building its view.
    pub(crate) fn cached_layout(&self, id: ViewId, proposed: LocalSize) -> Option<LocalSize> {
        let node = self.node(id);
        let cache = node.layout_cache.as_ref()?;
        if cache.proposed == proposed && self.still_valid(node, cache.stamp, &cache.foreign) {
            self.reuse_reads(&cache.foreign);
            Some(cache.size)
        } else {
            None
        }
    }

    pub(crate) fn store_layout(
        &mut self,
        id: ViewId,
        stamp: u64,
        foreign: Box<[ViewId]>,
        proposed: LocalSize,
        size: LocalSize,
    ) {
        self.node_mut(id).layout_cache = Some(LayoutCache {
            stamp,
            foreign,
            proposed,
            size,
        });
    }

    /// The accessibility node id a `state` view at `id` returned, if still valid. The nodes
    /// under it were sent in an earlier update and haven't changed.
    pub(crate) fn cached_access(&self, id: ViewId) -> Option<Option<accesskit::NodeId>> {
        let node = self.node(id);
        let cache = node.access_cache.as_ref()?;
        if self.still_valid(node, cache.stamp, &cache.foreign) {
            self.reuse_reads(&cache.foreign);
            Some(cache.id)
        } else {
            None
        }
    }

    pub(crate) fn store_access(
        &mut self,
        id: ViewId,
        stamp: u64,
        foreign: Box<[ViewId]>,
        result: Option<accesskit::NodeId>,
    ) {
        self.node_mut(id).access_cache = Some(AccessCache {
            stamp,
            foreign,
            id: result,
        });
    }

    /// Drops every `state` view's cached access result, so the next `access` walk gives the
    /// whole tree.
    pub(crate) fn clear_access_caches(&mut self) {
        for node in &mut self.nodes {
            node.access_cache = None;
        }
    }

    /// Records that an `anim` view is at `id`.
    pub(crate) fn mark_anim(&mut self, id: ViewId) {
        let mut node = id;
        while !node.is_default() {
            let n = &mut self.nodes[node.index as usize];
            if n.has_anim {
                break;
            }
            n.has_anim = true;
            node = n.parent;
        }
    }

    /// Can the `Event::Anim` pass skip the `state` view at `id`? Only if its last layout visited
    /// everything under it, nothing changed since, and no `anim` view was seen there.
    pub(crate) fn skip_anim(&self, id: ViewId) -> bool {
        let node = self.node(id);
        !node.has_anim
            && node
                .layout_cache
                .as_ref()
                .is_some_and(|c| self.still_valid(node, c.stamp, &c.foreign))
    }

    /// Can the `Event::Anim` pass skip the view at `id`, which need not be a `state` view?
    /// Only if no `anim` view was seen there, and the tree was laid out with nothing written
    /// since, so every `anim` view in it was seen.
    /// Has an `anim` view been seen at or under `id`?
    pub(crate) fn has_anim(&self, id: ViewId) -> bool {
        self.node(id).has_anim
    }

    pub(crate) fn skip_unmarked_anim(&self, id: ViewId) -> bool {
        !self.node(id).has_anim && self.marked_gen == Some(self.write_gen)
    }

    pub(crate) fn get_layout(&self, id: ViewId) -> LayoutBox {
        self.node(id).layout
    }

    pub(crate) fn update_layout(&mut self, id: ViewId, layout_box: LayoutBox) {
        let node = self.node_mut(id);
        node.layout = layout_box;
        #[cfg(test)]
        {
            node.has_layout = true;
        }
    }

    pub(crate) fn set_layout_offset(&mut self, id: ViewId, offset: LocalOffset) {
        let node = self.node_mut(id);
        node.layout.offset = offset;
        #[cfg(test)]
        {
            node.has_layout = true;
        }
    }

    /// Returns all layout entries with their paths (the labels from the root), sorted by path,
    /// for use in snapshot tests.
    #[cfg(test)]
    pub(crate) fn layout_entries(&self) -> Vec<(Vec<u64>, LayoutBox)> {
        fn walk(
            cx: &Context,
            id: ViewId,
            path: &mut Vec<u64>,
            out: &mut Vec<(Vec<u64>, LayoutBox)>,
        ) {
            let node = cx.node(id);
            path.push(node.label);
            if node.has_layout {
                out.push((path.clone(), node.layout));
            }
            for child in &node.children {
                if !child.is_default() {
                    walk(cx, *child, path, out);
                }
            }
            path.pop();
        }
        let mut entries = vec![];
        walk(self, self.root_id(), &mut vec![], &mut entries);
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        entries.dedup_by(|a, b| a.0 == b.0);
        entries
    }

    /// The keys the list at `id` was last synced to.
    #[cfg(test)]
    pub(crate) fn list_keys(&self, id: ViewId) -> &[u64] {
        self.node(id).list.as_ref().map_or(&[], |l| &l.keys)
    }

    /// Returns the id of the view at `path`, a list of labels from the root (whose label is 0),
    /// for tests.
    #[cfg(test)]
    pub(crate) fn id_at(&self, path: &[u64]) -> ViewId {
        assert_eq!(path.first(), Some(&0));
        let mut id = self.root_id();
        for label in &path[1..] {
            id = *self
                .node(id)
                .children
                .iter()
                .find(|c| !c.is_default() && self.nodes[c.index as usize].label == *label)
                .expect("no view at path");
        }
        id
    }

    /// The number of live nodes, for tests.
    #[cfg(test)]
    pub(crate) fn live_nodes(&self) -> usize {
        self.nodes.len() - self.free.len()
    }
}
