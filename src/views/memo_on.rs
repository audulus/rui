use crate::*;
use std::any::Any;

/// A `memo_on` view. Its own node is left to the views around it, which may cache on it: a
/// list caches each item on the item's node, whatever the item's root. The input and the
/// cached results are kept on its child, `cx.child(vid, 0)`, under which the view `func`
/// builds is.
#[derive(Clone)]
pub struct MemoOnView<T, V> {
    input: T,
    func: fn(&T, &Context) -> V,
}

impl<T, V> DynView for MemoOnView<T, V>
where
    T: Eq + Clone + 'static,
    V: View,
{
    fn process(
        &self,
        event: &Event,
        vid: ViewId,
        cx: &mut Context,
        actions: &mut Vec<Box<dyn Any>>,
    ) {
        let mid = cx.child(vid, 0);
        let before = cx.enter_memo(mid, &self.input, self.func as usize);
        if !(matches!(event, Event::Anim) && cx.skip_anim(mid)) {
            let cid = cx.child(mid, 0);
            (self.func)(&self.input, cx).process(event, cid, cx, actions);
        }
        cx.leave_memo(before);
    }

    fn draw(&self, vid: ViewId, args: &mut DrawArgs) {
        let mid = args.cx.child(vid, 0);
        let before = args.cx.enter_memo(mid, &self.input, self.func as usize);
        let cid = args.cx.child(mid, 0);
        (self.func)(&self.input, args.cx).draw(cid, args);
        args.cx.leave_memo(before);
    }

    fn layout(&self, vid: ViewId, args: &mut LayoutArgs) -> LocalSize {
        let mid = args.cx.child(vid, 0);
        let before = args.cx.enter_memo(mid, &self.input, self.func as usize);

        // Reuse the last layout unless the proposed size or the input changed, or a state it
        // depends on was written: one under it, or one it read.
        if let Some(size) = args.cx.cached_layout(mid, args.sz) {
            args.cx.leave_memo(before);
            return size;
        }

        let stamp = args.cx.write_gen;
        let proposed = args.sz;
        args.cx.begin_memo_layout(mid, stamp);
        let reads = args.cx.begin_reads();

        let view = (self.func)(&self.input, args.cx);
        let cid = args.cx.child(mid, 0);
        let child_size = view.layout(cid, args);

        let foreign = args.cx.end_reads(mid, reads);
        args.cx.leave_memo(before);

        let layout_box = LayoutBox {
            rect: LocalRect::new(LocalPoint::zero(), child_size),
            offset: LocalOffset::zero(),
        };
        args.cx.update_layout(mid, layout_box);
        args.cx.update_layout(vid, layout_box);
        args.cx
            .store_layout(mid, stamp, foreign, proposed, child_size);

        child_size
    }

    fn dirty(&self, vid: ViewId, xform: LocalToWorld, cx: &mut Context) {
        let mid = cx.child(vid, 0);
        let before = cx.enter_memo(mid, &self.input, self.func as usize);
        if cx.memo_input_gen(mid) > cx.clean_gen {
            // A new input: redraw all of it.
            let rect = cx.get_layout(mid).rect;
            let pts: [LocalPoint; 4] = [
                rect.min(),
                [rect.max_x(), rect.min_y()].into(),
                [rect.min_x(), rect.max_y()].into(),
                rect.max(),
            ];
            let world_pts = pts.map(|p| xform.transform_point(p));
            cx.dirty_region.add_rect(WorldRect::from_points(world_pts));
        } else if cx.is_subtree_dirty(mid) {
            let cid = cx.child(mid, 0);
            (self.func)(&self.input, cx).dirty(cid, xform, cx);
        }
        cx.leave_memo(before);
    }

    fn hittest(&self, vid: ViewId, pt: LocalPoint, cx: &mut Context) -> Option<ViewId> {
        let mid = cx.child(vid, 0);
        let before = cx.enter_memo(mid, &self.input, self.func as usize);
        let cid = cx.child(mid, 0);
        let hit = (self.func)(&self.input, cx).hittest(cid, pt, cx);
        cx.leave_memo(before);
        hit
    }

    fn commands(&self, vid: ViewId, cx: &mut Context, cmds: &mut Vec<CommandInfo>) {
        let mid = cx.child(vid, 0);
        let before = cx.enter_memo(mid, &self.input, self.func as usize);
        let cid = cx.child(mid, 0);
        (self.func)(&self.input, cx).commands(cid, cx, cmds);
        cx.leave_memo(before);
    }

    fn access(
        &self,
        vid: ViewId,
        cx: &mut Context,
        nodes: &mut Vec<(accesskit::NodeId, accesskit::Node)>,
    ) -> Option<accesskit::NodeId> {
        let mid = cx.child(vid, 0);
        let before = cx.enter_memo(mid, &self.input, self.func as usize);

        // The nodes under this view were sent in an earlier update and nothing they depend on
        // changed since.
        if let Some(id) = cx.cached_access(mid) {
            cx.leave_memo(before);
            return id;
        }

        let stamp = cx.write_gen;
        let reads = cx.begin_reads();
        let cid = cx.child(mid, 0);
        let id = (self.func)(&self.input, cx).access(cid, cx, nodes);
        let foreign = cx.end_reads(mid, reads);
        cx.leave_memo(before);
        cx.store_access(mid, stamp, foreign, id);
        id
    }
}

impl<T, V> private::Sealed for MemoOnView<T, V> {}

/// Caches the layout and accessibility nodes of the view `f` builds from `input`, apart from
/// whatever the enclosing views read.
///
/// `f` is a function pointer, or a closure that captures nothing, so `input` is the only data
/// that reaches it from the views around it; anything else it uses comes through the
/// `Context`, whose reads are tracked. The view is laid out again only when `input` or `f`
/// differs from the last one (the branches of an `if` may give different functions), when it's
/// proposed another size, after `Context::invalidate_all`, or when a state under it or a state
/// `f` or its views read is written. A write to the state of an enclosing `state` view leaves
/// it alone unless `input` changed.
///
/// `input` is `Eq`, so a value always equals itself: an `f32`, which can be NaN, goes in a
/// type that compares its bits (`f32::to_bits`), or in an integer of what it shows.
///
/// ```no_run
/// # use rui::*;
/// #[derive(Default)]
/// struct Model {
///     count: u32,
///     title: String,
/// }
///
/// fn main() {
///     state(Model::default, |model, cx| {
///         vstack((
///             cx[model].title.clone(),
///             // Laid out again only when `count` changes, not `title`.
///             memo_on(cx[model].count, |n, _| format!("{n}").padding(Auto)),
///         ))
///     })
///     .run()
/// }
/// ```
///
/// Comparing `input` with the last one happens in every walk, so it should be cheap: an `Arc`
/// compared with `Arc::ptr_eq` (in a wrapper type) suits a large part of a model. As with
/// `memo`, `f` is still called, and its views built, on every draw, event and dirty walk. A new
/// input makes lists around the `memo_on` check all their keys on their next walk, as
/// `invalidate_all` does. Inside it, lists don't depend on what the views above it read, so a
/// write in one of their items lays out only that item, whatever else was written.
pub fn memo_on<T: Eq + Clone + 'static, V: View>(input: T, f: fn(&T, &Context) -> V) -> impl View {
    MemoOnView { input, func: f }
}
