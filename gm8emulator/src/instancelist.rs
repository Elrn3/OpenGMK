use crate::{
    gml,
    instance::{Instance, InstanceState},
    numbermap::NumberMap,
    tile::Tile,
    types::ID,
};
use serde::{
    de::{SeqAccess, Visitor},
    ser::{SerializeSeq, SerializeStruct},
    Deserialize, Deserializer, Serialize, Serializer,
};
use std::fmt;

/// Elements per Chunk (fixed size).
const CHUNK_SIZE: usize = 256;

/// Slab-like fixed size memory chunk with standard vacant/occupied system.
#[derive(Clone)]
struct Chunk<T> {
    slots: Box<[Option<T>; CHUNK_SIZE]>,
    vacant: usize,
}

/// How many chunks ChunkList preallocates (16 + 102400 bytes each for instances).
static CHUNKS_PREALLOCATED: usize = 8;

/// Growable container managing allocated Chunks.
#[derive(Clone)]
struct ChunkList<T>(Vec<Chunk<T>>);

impl<T> Chunk<T> {
    // TODO: This is somewhat annoying. See the similar comment in 'handleman'.
    const NONE_INIT: Option<T> = None;

    pub fn new() -> Self {
        Self { slots: Box::new([Self::NONE_INIT; CHUNK_SIZE]), vacant: CHUNK_SIZE }
    }
}

impl<T> ChunkList<T> {
    fn new() -> Self {
        Self({
            let mut chunks = Vec::with_capacity(CHUNKS_PREALLOCATED);
            for _ in 0..CHUNKS_PREALLOCATED {
                chunks.push(Chunk::new());
            }
            chunks
        })
    }

    fn get(&self, idx: usize) -> Option<&T> {
        // Calculating these right next to each other guarantees they'll be optimized to a single div op.
        // Using [] in chunk.slots won't be bounds checked since LLVM will see %CHUNK_SIZE.
        let idx_div = idx / CHUNK_SIZE;
        let idx_mod = idx % CHUNK_SIZE;
        self.0.get(idx_div).and_then(|chunk| chunk.slots[idx_mod].as_ref())
    }

    fn insert(&mut self, t: T) -> usize {
        match self.0.iter_mut().enumerate().find(|(_, chunk)| chunk.vacant != 0) {
            Some((idx, chunk)) => {
                chunk.vacant -= 1;
                match chunk.slots.iter_mut().enumerate().find(|(_, slot)| slot.is_none()) {
                    Some((slot_idx, slot @ None)) => {
                        *slot = Some(t);
                        (idx * CHUNK_SIZE) + slot_idx
                    },
                    _ => unreachable!(),
                }
            },
            None => {
                let mut chunk = Chunk::new();
                chunk.vacant -= 1;
                chunk.slots[0] = Some(t);
                self.0.push(chunk);
                (self.0.len() - 1) * CHUNK_SIZE
            },
        }
    }

    fn iter(&self) -> impl Iterator<Item = &Chunk<T>> {
        self.0.iter()
    }

    fn iter_mut(&mut self) -> impl Iterator<Item = &mut Chunk<T>> {
        self.0.iter_mut()
    }

    fn remove(&mut self, idx: usize) {
        let idx_div = idx / CHUNK_SIZE;
        let idx_mod = idx % CHUNK_SIZE;
        self.0.get_mut(idx_div).map(|chunk| {
            chunk.slots[idx_mod] = None;
            chunk.vacant += 1;
        });
    }

    /// IWannaOpen: removes an element and gives it back
    fn take(&mut self, idx: usize) -> Option<T> {
        let chunk = self.0.get_mut(idx / CHUNK_SIZE)?;
        let element = chunk.slots[idx % CHUNK_SIZE].take()?;
        chunk.vacant += 1;
        Some(element)
    }

    fn remove_with(&mut self, mut f: impl FnMut(&T) -> bool) -> usize {
        let mut count = 0;
        for chunk in self.iter_mut() {
            for slot in chunk.slots.iter_mut() {
                if let Some(t) = slot {
                    if f(&*t) {
                        *slot = None;
                        chunk.vacant += 1;
                        count += 1;
                    }
                }
            }
        }
        count
    }

    fn remove_as_vec(&mut self, mut f: impl FnMut(&T) -> bool) -> Vec<T> {
        let mut output = Vec::new();
        for chunk in self.iter_mut() {
            for slot in chunk.slots.iter_mut() {
                if let Some(t) = slot {
                    if f(&*t) {
                        // SAFETY: We already checked that this instance is `Some` before taking it
                        let instance = unsafe { slot.take().unwrap_unchecked() };
                        output.push(instance);
                        chunk.vacant += 1;
                    }
                }
            }
        }
        output
    }

    fn clear(&mut self) {
        for chunk in self.iter_mut() {
            for slot in chunk.slots.iter_mut() {
                *slot = None;
            }
            chunk.vacant = CHUNK_SIZE;
        }
    }
}

// non-borrowing instancelist iterator things
fn nb_il_iter(coll: &[usize], idx: &mut usize, list: &InstanceList, state: InstanceState) -> Option<usize> {
    coll.get(*idx..)?.iter().enumerate().find(|(_, &inst_idx)| list.get(inst_idx).state.get() == state).map(
        |(idx_offset, val)| {
            *idx += idx_offset + 1;
            *val
        },
    )
}

// the function above but more generic
fn nb_coll_iter_advance<T: Copy>(coll: &[T], idx: &mut usize) -> Option<T> {
    coll.get(*idx).map(|val| {
        *idx += 1;
        *val
    })
}

#[derive(Clone, Deserialize)]
pub struct InstanceList {
    chunks: ChunkList<Instance>,
    draw_order: Vec<usize>,
    object_id_map: NumberMap<ID, Vec<usize>>, // Object ID <-> Count
    object_id_map_inherit: NumberMap<ID, Vec<usize>>,
    /// IWannaOpen: set in a GameMaker: Studio game, which orders its instances differently (see `GmsOrder`)
    #[serde(skip)]
    gms: Option<Box<GmsOrder>>,
}

/// IWannaOpen: how GameMaker: Studio 1.4 keeps its instances, as its own runner shows them (gmsref/reference.txt):
/// - `draw_order` stays sorted by the depth each instance was put into it with (`Instance::gms_placed_depth`), highest
///   first, and a new instance goes in at once before the others of its depth. Drawing and `with (all)` go through it in this order; the room's start and end events go through it
///   backwards.
/// - Each object's list (`object_id_map`, and `object_id_map_inherit` with its children's instances) is in the order
///   instances joined it: the order its events run in and `instance_find` counts in. An instance only runs an event
///   if it was in the list when the event began (see `gms_begin_phase`).
/// - `with (object)` goes first through the instances activated since the last `gms_process`, last activated first,
///   then through the rest of the object's list backwards, newest first. When that makes exactly two instances, it
///   goes through them the other way round.
/// - A change of depth only moves an instance in `draw_order` later, in `gms_process`, which runs before the step and
///   before drawing. The changed ones are moved one by one, in the order they changed in, each before the others of its
///   depth. Until then, the depths they were put there with still count: Heavenly Host's cherry stage changes 190
///   depths in its creation code, then makes the player, which has to go in front of the door it comes from.
/// - A deactivated instance is skipped at once but only taken out of the lists in `gms_process`. Activated before that,
///   it keeps its places. Activated after, it comes back into the lists in the next `gms_process`, as the newest
///   instance of its object, and before the others of its depth in `draw_order`. Instances come back in the order
///   they're kept out of the lists in: the ones that left together in the order they had in `draw_order`, but
///   backwards, and after the ones that left later.
#[derive(Clone, Default)]
struct GmsOrder {
    /// Counts instances joining object lists, for `Instance::gms_serial`
    serial: u64,
    /// Instances that joined their object's list from this serial on don't run the event being run
    phase_limit: u64,
    /// Instances whose depth changed since the last `gms_process`, in that order
    depth_changed: std::cell::RefCell<Vec<usize>>,
    /// Instances activated since the last `gms_process`, last activated first, for `with (object)`
    activated: Vec<usize>,
    /// Deactivated instances that were taken out of the lists, in the order they come back in
    detached: Vec<usize>,
}

// generic purpose non-borrowing iterators
pub struct ILIterDrawOrder(usize, usize, Option<std::rc::Rc<[usize]>>);
pub struct ILIterInactive(usize, usize, Option<Vec<usize>>);
impl ILIterDrawOrder {
    pub fn next(&mut self, list: &InstanceList) -> Option<usize> {
        match &self.2 {
            Some(snapshot) => nb_il_iter(snapshot, &mut self.0, &list, InstanceState::Active),
            None => nb_il_iter(&list.draw_order[..self.1], &mut self.0, &list, InstanceState::Active),
        }
    }
}
impl ILIterInactive {
    pub fn next(&mut self, list: &InstanceList) -> Option<usize> {
        match &self.2 {
            Some(snapshot) => nb_il_iter(snapshot, &mut self.0, &list, InstanceState::Inactive),
            None => nb_il_iter(&list.draw_order[..self.1], &mut self.0, &list, InstanceState::Inactive),
        }
    }
}

// iteration by identity (each object or each object that parents said object)
pub struct IdentityIter {
    count: usize,
    position: usize,
    object_index: ID,
    state: InstanceState,
    /// IWannaOpen: in a GameMaker: Studio game, the instances in its order (see `InstanceList::gms_identity_order`)
    gms_order: Option<Vec<usize>>,
}
impl IdentityIter {
    pub fn next(&mut self, list: &InstanceList) -> Option<usize> {
        if let Some(order) = &self.gms_order {
            return nb_il_iter(order, &mut self.position, list, self.state)
        }
        if self.position < self.count {
            list.object_id_map_inherit.get(&self.object_index).and_then(|v| nb_il_iter(v, &mut self.position, list, self.state))
        } else {
            None
        }
    }
}

/// iteration, filtering by object id, in insertion order (does NOT follow parents)
pub struct ObjectIter {
    // count of objects (stored to optimize and match GM8 weird behaviour)
    count: usize,
    // position in the insert-order vec
    position: usize,
    // object index
    object_index: ID,
}
impl ObjectIter {
    pub fn next(&mut self, list: &InstanceList) -> Option<usize> {
        if self.position < self.count {
            list.object_id_map.get(&self.object_index).and_then(|v| match &list.gms {
                // IWannaOpen: GameMaker: Studio skips instances that joined after the event began
                Some(gms) => {
                    let found = v.get(self.position..)?.iter().enumerate().find(|(_, &h)| {
                        let instance = list.get(h);
                        instance.state.get() == InstanceState::Active && instance.gms_serial.get() < gms.phase_limit
                    });
                    found.map(|(offset, &h)| {
                        self.position += offset + 1;
                        h
                    })
                },
                None => nb_il_iter(v, &mut self.position, list, InstanceState::Active),
            })
        } else {
            None
        }
    }
}

impl InstanceList {
    pub fn new() -> Self {
        Self {
            chunks: ChunkList::new(),
            draw_order: Vec::new(),
            object_id_map: Default::default(),
            object_id_map_inherit: Default::default(),
            gms: None,
        }
    }

    /// IWannaOpen: a list that orders its instances as GameMaker: Studio does
    pub fn new_gms() -> Self {
        Self { gms: Some(Box::new(GmsOrder { phase_limit: u64::MAX, ..Default::default() })), ..Self::new() }
    }

    pub fn is_gms(&self) -> bool {
        self.gms.is_some()
    }

    /// IWannaOpen: starts running an event in a GameMaker: Studio game, which only instances already in their object's
    /// list run. Returns what to give `gms_end_phase` afterwards.
    pub fn gms_begin_phase(&mut self) -> u64 {
        match &mut self.gms {
            Some(gms) => std::mem::replace(&mut gms.phase_limit, gms.serial),
            None => u64::MAX,
        }
    }

    pub fn gms_end_phase(&mut self, previous: u64) {
        if let Some(gms) = &mut self.gms {
            gms.phase_limit = previous;
        }
    }

    /// IWannaOpen: notes that an instance's depth changed in a GameMaker: Studio game, for `gms_process`
    pub fn gms_depth_changed(&self, handle: usize) {
        if let Some(gms) = &self.gms {
            let mut changed = gms.depth_changed.borrow_mut();
            if !changed.contains(&handle) {
                changed.push(handle);
            }
        }
    }

    /// IWannaOpen: puts an instance into `draw_order` where its depth says, before the others of that depth. The
    /// others count with the depth they were put there with, not with one they've been given since.
    fn gms_place(&mut self, handle: usize) {
        let instance = self.get(handle);
        let depth = instance.depth.get();
        instance.gms_placed_depth.set(depth);
        let slot = self.draw_order.partition_point(|&h| self.get(h).gms_placed_depth.get() > depth);
        self.draw_order.insert(slot, handle);
    }

    /// IWannaOpen: adds an instance to its object's lists, as the newest
    fn gms_join_objects(&mut self, handle: usize) {
        if let Some(gms) = &mut self.gms {
            self.chunks.get(handle).unwrap().gms_serial.set(gms.serial);
            gms.serial += 1;
        }
        let instance = self.get(handle);
        let object_id = instance.object_index.get();
        let parents = instance.parents.clone();
        self.object_id_map.entry(object_id).or_insert(Vec::new()).push(handle);
        for &parent in parents.borrow().iter() {
            self.object_id_map_inherit.entry(parent).or_insert(Vec::new()).push(handle);
        }
    }

    /// IWannaOpen: what GameMaker: Studio does before the step and before drawing: deactivated instances leave the
    /// lists, instances whose depth changed go before the others of their depth, and activated instances that had left
    /// the lists come back into them
    pub fn gms_process(&mut self) {
        let mut gms = match self.gms.take() {
            Some(gms) => gms,
            None => return,
        };
        // deactivated instances leave all lists
        let inactive = |list: &Self, h: &usize| list.get(*h).state.get() == InstanceState::Inactive;
        let leaving: Vec<usize> = self.draw_order.iter().filter(|h| inactive(self, h)).copied().collect();
        if !leaving.is_empty() {
            self.draw_order.retain(|h| !leaving.contains(h));
            for list in self.object_id_map.values_mut().chain(self.object_id_map_inherit.values_mut()) {
                list.retain(|h| !leaving.contains(h));
            }
            gms.detached.splice(0..0, leaving.into_iter().rev());
        }
        // depth changes, then activated instances, each going before the others of its depth
        let changed = std::mem::take(&mut *gms.depth_changed.borrow_mut());
        let returning: Vec<usize> = gms.detached.iter().copied().filter(|h| !inactive(self, h)).collect();
        if !returning.is_empty() {
            gms.detached.retain(|h| inactive(self, h));
        }
        gms.activated.clear();
        self.gms = Some(gms);
        for handle in changed {
            if let Some(position) = self.draw_order.iter().position(|&h| h == handle) {
                self.draw_order.remove(position);
                self.gms_place(handle);
            }
        }
        for handle in returning {
            self.gms_join_objects(handle);
            self.gms_place(handle);
        }
    }

    /// IWannaOpen: the active instances of an object and its children, in the order `with` goes through them in
    /// GameMaker: Studio (see `GmsOrder`), but without turning two instances round
    fn gms_identity_order(&self, object_index: ID) -> Vec<usize> {
        let gms = match &self.gms {
            Some(gms) => gms,
            None => return Vec::new(),
        };
        let active = |h: usize| self.get(h).state.get() == InstanceState::Active;
        let mut order: Vec<usize> = gms
            .activated
            .iter()
            .copied()
            .filter(|&h| active(h) && self.get(h).parents.borrow().contains(&object_index))
            .collect();
        let activated = order.len();
        if let Some(list) = self.object_id_map_inherit.get(&object_index) {
            let recent = &order[..activated];
            let rest: Vec<usize> = list.iter().rev().copied().filter(|&h| active(h) && !recent.contains(&h)).collect();
            order.extend(rest);
        }
        order
    }

    /// IWannaOpen: the instances `with (object)` goes through in GameMaker: Studio, in its order (see `GmsOrder`)
    pub fn gms_with_order(&self, object_index: ID) -> Vec<usize> {
        let mut order = self.gms_identity_order(object_index);
        if order.len() == 2 {
            order.swap(0, 1);
        }
        order
    }

    /// IWannaOpen: the instances in `draw_order` as they are now, to draw them even if new ones come in while doing so
    pub fn iter_by_drawing_snapshot(&self) -> ILIterDrawOrder {
        ILIterDrawOrder(0, self.draw_order.len(), Some(self.draw_order.as_slice().into()))
    }

    /// IWannaOpen: the active instances from the back of `draw_order`, which is how GameMaker: Studio runs a room's
    /// start and end events
    pub fn draw_order_backwards(&self) -> Vec<usize> {
        self.iter_draw_order_backwards().collect()
    }

    pub fn iter_draw_order_backwards(&self) -> impl Iterator<Item = usize> + '_ {
        self.draw_order.iter().rev().copied().filter(|&h| self.get(h).state.get() == InstanceState::Active)
    }

    pub fn get(&self, idx: usize) -> &Instance {
        self.chunks.get(idx).unwrap_or_else(|| panic!("Invalid instance handle to InstanceList::get(): {}", idx))
    }

    pub fn get_by_instid(&self, instance_index: ID) -> Option<usize> {
        // gm8 will check the entire instance list if the first one doesn't match
        // instances shouldn't have matching ids anyway so eh it's faster to short circuit
        // IWannaOpen: in GameMaker: Studio, also activated instances still out of the lists
        let detached = self.gms.as_ref().map_or(&[][..], |gms| gms.detached.as_slice());
        self.draw_order
            .iter()
            .chain(detached.iter())
            .copied()
            .find(|&inst| self.get(inst).id.get() == instance_index)
            .filter(|&inst| self.get(inst).state.get() == InstanceState::Active)
    }

    pub fn count(&self, object_index: ID) -> usize {
        // IWannaOpen: GameMaker: Studio only counts activated instances once they're back in the lists
        let active = |h: &usize| self.get(*h).state.get() == InstanceState::Active;
        self.object_id_map_inherit.get(&object_index).map(|v| v.iter().filter(|h| active(h)).count()).unwrap_or_default()
    }

    /// IWannaOpen: the `n`th active instance of an object or its children in GameMaker: Studio, which counts in the
    /// order they joined the object's list
    pub fn gms_find(&self, object_index: ID, n: usize) -> Option<usize> {
        let active = |h: &usize| self.get(*h).state.get() == InstanceState::Active;
        self.object_id_map_inherit.get(&object_index)?.iter().filter(|h| active(h)).nth(n).copied()
    }

    pub fn any_active(&self) -> bool {
        self.draw_order.iter().filter(|&&inst_idx| self.get(inst_idx).is_active()).next().is_some()
    }

    pub fn count_all_active(&self) -> usize {
        self.draw_order.iter().filter(|&&inst_idx| self.get(inst_idx).is_active()).count()
    }

    pub fn count_all(&self) -> usize {
        self.draw_order.iter().filter(|&&inst_idx| self.get(inst_idx).state.get() != InstanceState::Inactive).count()
    }

    pub fn instance_at(&self, n: usize) -> ID {
        self.draw_order
            .iter()
            .filter(|&&inst_idx| self.get(inst_idx).state.get() != InstanceState::Inactive)
            .nth(n)
            .map(|inst_idx| self.get(*inst_idx).id.get())
            .unwrap_or(gml::NOONE)
    }

    pub fn draw_sort(&mut self) {
        self.draw_order.sort_by(|&idx1, &idx2| {
            // TODO: Bench if this is faster with unreachable_unchecked...
            let left = self.chunks.get(idx1).unwrap();
            let right = self.chunks.get(idx2).unwrap();

            // Draw order is sorted by depth (higher is lowest...)
            right.depth.get().cmp_nan_first(&left.depth.get())
        })
    }

    pub fn iter_by_drawing(&self) -> ILIterDrawOrder {
        ILIterDrawOrder(0, self.draw_order.len(), None)
    }

    pub fn iter_inactive(&self) -> ILIterInactive {
        match &self.gms {
            // IWannaOpen: in GameMaker: Studio, the ones still in the lists in the order they joined them, which is how
            // activating them puts them in `GmsOrder::activated` (gmsref), then the ones that have left the lists
            Some(gms) => {
                let mut all: Vec<usize> = self
                    .draw_order
                    .iter()
                    .copied()
                    .filter(|&h| self.get(h).state.get() == InstanceState::Inactive)
                    .collect();
                all.sort_by_key(|&h| self.get(h).gms_serial.get());
                all.extend(gms.detached.iter().copied());
                ILIterInactive(0, 0, Some(all))
            },
            None => ILIterInactive(0, self.draw_order.len(), None),
        }
    }

    pub fn iter_by_identity(&self, object_index: ID) -> IdentityIter {
        IdentityIter {
            count: self.object_id_map_inherit.get(&object_index).map(|v| v.len()).unwrap_or(0),
            position: 0,
            object_index,
            state: InstanceState::Active,
            gms_order: self.gms.as_ref().map(|_| self.gms_identity_order(object_index)),
        }
    }

    pub fn iter_by_object(&self, object_index: ID) -> ObjectIter {
        ObjectIter {
            count: self.object_id_map.get(&object_index).map(|v| v.len()).unwrap_or(0),
            position: 0,
            object_index: object_index,
        }
    }

    pub fn insert(&mut self, el: Instance) -> usize {
        if self.gms.is_some() {
            // IWannaOpen: GameMaker: Studio puts a new instance before the others of its depth
            let value = self.chunks.insert(el);
            self.gms_place(value);
            self.gms_join_objects(value);
            return value
        }
        let object_id = el.object_index.get();
        let value = self.chunks.insert(el);
        self.draw_order.push(value);
        self.object_id_map.entry(object_id).or_insert(Vec::new()).push(value);
        for &parent in self.get(value).parents.clone().borrow().iter() {
            self.object_id_map_inherit.entry(parent).or_insert(Vec::new()).push(value);
        }
        value
    }

    pub fn insert_dummy(&mut self, el: Instance) -> usize {
        self.chunks.insert(el)
    }

    pub fn remove_dummy(&mut self, instance: usize) {
        self.chunks.remove(instance)
    }

    pub fn refresh_maps(&mut self) {
        if self.gms.is_some() {
            // IWannaOpen: GameMaker: Studio's lists change as instances come and go (see `GmsOrder`)
            return
        }
        self.object_id_map.clear();
        self.object_id_map_inherit.clear();

        let mut iter = self.iter_by_drawing();
        while let Some(handle) = iter.next(self) {
            let instance = self.get(handle);
            let object_id = instance.object_index.get();
            let parents = instance.parents.clone();
            self.object_id_map.entry(object_id).or_default().push(handle);
            for &parent in parents.borrow().iter() {
                self.object_id_map_inherit.entry(parent).or_insert(Vec::new()).push(handle);
            }
        }
    }

    // Don't forget to call finish_activation_changes(false) later!
    pub fn deactivate(&mut self, handle: usize) {
        let instance = self.get(handle);
        if instance.state.get() == InstanceState::Active {
            instance.state.set(InstanceState::Inactive);
        }
    }

    // Don't forget to call finish_activation_changes(true) later!
    pub fn activate(&mut self, handle: usize) {
        let instance = self.get(handle);
        if instance.state.get() == InstanceState::Inactive {
            instance.state.set(InstanceState::Active);
            // IWannaOpen: in GameMaker: Studio, `with` goes through it first until the next `gms_process`, which also
            // puts it back into the lists if it had left them
            if let Some(gms) = &mut self.gms {
                gms.activated.retain(|&h| h != handle);
                gms.activated.insert(0, handle);
            }
        }
    }

    pub fn mark_deleted(&mut self, handle: usize) {
        let instance = self.get(handle);
        if instance.state.get() != InstanceState::Deleted {
            instance.state.set(InstanceState::Deleted);
        }
    }

    pub fn obj_count_hint(&mut self, n: usize) {
        self.object_id_map.reserve((n as isize - self.object_id_map.len() as isize).max(0) as usize);
    }

    pub fn remove_with(&mut self, f: impl Fn(&Instance) -> bool) {
        if self.chunks.remove_with(f) > 0 {
            self.draw_order.retain(|idx| self.chunks.get(*idx).is_some());
            self.gms_forget_removed();
            self.refresh_maps();
        }
    }

    pub fn remove_as_vec(&mut self, f: impl Fn(&Instance) -> bool) -> Vec<Instance> {
        if let Some(gms) = &self.gms {
            // IWannaOpen: in GameMaker: Studio, in the order they'd be put back in to keep it: from the back of
            // `draw_order`, then the ones out of it
            let all = self.draw_order.iter().rev().chain(gms.detached.iter());
            let taken: Vec<usize> = all.copied().filter(|&h| f(self.get(h))).collect();
            let instances = taken.iter().filter_map(|&h| self.chunks.take(h)).collect();
            if !taken.is_empty() {
                self.draw_order.retain(|idx| self.chunks.get(*idx).is_some());
                self.gms_forget_removed();
            }
            return instances
        }
        let instances = self.chunks.remove_as_vec(f);
        if instances.len() > 0 {
            self.draw_order.retain(|idx| self.chunks.get(*idx).is_some());
            self.refresh_maps();
        }
        instances
    }

    /// IWannaOpen: takes removed instances out of GameMaker: Studio's other lists, keeping their order
    fn gms_forget_removed(&mut self) {
        if let Some(gms) = &mut self.gms {
            let chunks = &self.chunks;
            let exists = |h: &usize| chunks.get(*h).is_some();
            for list in self.object_id_map.values_mut().chain(self.object_id_map_inherit.values_mut()) {
                list.retain(exists);
            }
            gms.activated.retain(exists);
            gms.detached.retain(exists);
            gms.depth_changed.borrow_mut().retain(exists);
        }
    }
}

#[derive(Clone, Deserialize)]
pub struct TileList {
    chunks: ChunkList<Tile>,
    draw_order: Vec<usize>,
}

// generic purpose non-borrowing iterators
pub struct TLIterDrawOrder(usize);
impl TLIterDrawOrder {
    pub fn next(&mut self, list: &TileList) -> Option<usize> {
        nb_coll_iter_advance(&list.draw_order, &mut self.0)
    }
}

impl TileList {
    pub fn new() -> Self {
        Self { chunks: ChunkList::new(), draw_order: Vec::new() }
    }

    pub fn get(&self, idx: usize) -> &Tile {
        self.chunks.get(idx).unwrap_or_else(|| panic!("Invalid instance handle to TileList::get(): {}", idx))
    }

    pub fn get_by_tileid(&self, tile_id: ID) -> Option<usize> {
        self.draw_order.iter().copied().find(|&inst| self.get(inst).id.get() == tile_id)
    }

    pub const fn iter_by_drawing(&self) -> TLIterDrawOrder {
        TLIterDrawOrder(0)
    }

    pub fn draw_sort(&mut self) {
        self.draw_order.sort_by(|&idx1, &idx2| {
            // TODO: (dupe) Bench if this is faster with unreachable_unchecked...
            let left = self.chunks.get(idx1).unwrap();
            let right = self.chunks.get(idx2).unwrap();

            right.depth.get().cmp_nan_first(&left.depth.get())
        })
    }

    pub fn insert(&mut self, el: Tile) -> usize {
        let value = self.chunks.insert(el);
        self.draw_order.push(value);
        value
    }

    pub fn remove(&mut self, idx: usize) {
        self.chunks.remove(idx);
        self.draw_order.retain(|&i| i != idx);
    }

    pub fn remove_with(&mut self, f: impl Fn(&Tile) -> bool) {
        let mut removed_any = false;
        self.chunks.remove_with(|x| {
            let remove = f(x);
            if remove {
                removed_any = true;
            }
            remove
        });
        if removed_any {
            self.draw_order.retain(|idx| self.chunks.get(*idx).is_some());
        }
    }

    pub fn clear(&mut self) {
        self.chunks.clear();
        self.draw_order.clear();
    }
}

impl<T> Serialize for ChunkList<T>
where
    T: Serialize,
{
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let count = self.0.iter().map(|x| x.slots.iter().flatten().count()).sum();
        let mut seq = serializer.serialize_seq(Some(count))?;
        for element in self.0.iter().map(|x| x.slots.iter()).flatten() {
            if let Some(inst) = element {
                seq.serialize_element(inst)?;
            }
        }
        seq.end()
    }
}

impl<'de, T> Deserialize<'de> for ChunkList<T>
where
    T: Deserialize<'de>,
{
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct InstanceVisitor<T> {
            phantom: std::marker::PhantomData<T>,
        }

        impl<'v, T> Visitor<'v> for InstanceVisitor<T>
        where
            T: Deserialize<'v>,
        {
            type Value = ChunkList<T>;

            fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
                formatter.write_str("a sequence")
            }

            fn visit_seq<V>(self, mut seq: V) -> Result<Self::Value, V::Error>
            where
                V: SeqAccess<'v>,
            {
                let mut list = ChunkList::new();

                while let Some(instance) = seq.next_element::<T>()? {
                    list.insert(instance);
                }

                Ok(list)
            }
        }

        deserializer.deserialize_seq(InstanceVisitor::<T> { phantom: Default::default() })
    }
}

impl Serialize for InstanceList {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let mut list = serializer.serialize_struct("InstanceList", 5)?;
        list.serialize_field("chunks", &self.chunks)?;
        list.serialize_field("draw_order", &defrag(&self.draw_order))?;
        list.serialize_field("object_id_map", &defrag_map(&self.object_id_map, &self.draw_order))?;
        list.serialize_field("object_id_map_inherit", &defrag_map(&self.object_id_map_inherit, &self.draw_order))?;
        list.end()
    }
}

impl Serialize for TileList {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let mut list = serializer.serialize_struct("TileList", 3)?;
        list.serialize_field("chunks", &self.chunks)?;
        list.serialize_field("draw_order", &defrag(&self.draw_order))?;
        list.end()
    }
}

fn defrag(list: &[usize]) -> Vec<usize> {
    let mut output = Vec::with_capacity(list.len());
    for i in list.iter() {
        output.push(list.iter().copied().filter(|x| x < i).count())
    }
    output
}

fn defrag_map(map: &NumberMap<i32, Vec<usize>>, all_insts: &[usize]) -> NumberMap<i32, Vec<usize>> {
    let mut output = NumberMap::default();
    for (obj_id, in_vec) in map.iter() {
        let mut out_vec = Vec::with_capacity(in_vec.len());
        for i in in_vec.iter() {
            out_vec.push(all_insts.iter().copied().filter(|x| x < i).count())
        }
        output.insert(*obj_id, out_vec);
    }
    output
}

// TODO: Maybe preallocating order/draw_order would increase perf - test this!
