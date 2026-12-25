use crate::{gml::Value, instance::DummyFieldHolder, types::ID};

#[derive(Default)]
pub struct Context {
    /// InstanceList handle to the "self" instance
    pub this: usize,

    /// InstanceList handle to the "other" instance
    pub other: usize,

    /// Index of the action currently being executed, starting at 0
    pub event_action: usize,

    /// Whether the drag-n-drop "relative" box was checked - accessed in GML with argument_relative
    pub relative: bool,

    /// Type of event (0-11) currently being executed
    pub event_type: usize,

    /// Sub-event ID
    pub event_number: usize,

    /// The ID of the object which owns this event - note that this isn't necessarily the same as
    /// self.object_index, as the event could have been inherited from a parent object
    pub event_object: ID,

    /// Local variables specific to this context
    pub locals: DummyFieldHolder,

    /// Return value from this execution - should be initialized to zero as it won't necessarily be written
    pub return_value: Value,
}

impl Context {
    /// Creates a default context with a given instance handle as both the `self` and `other` parameters.
    #[inline(always)]
    pub fn with_single_instance(handle: usize) -> Self {
        Self { this: handle, other: handle, ..Default::default() }
    }

    /// Creates a new context with a default `locals` map, and all other values copied from another context.
    #[inline(always)]
    pub fn for_call(context: &Self) -> Self {
        Self { locals: DummyFieldHolder::new(), return_value: Default::default(), ..*context }
    }
}

/// IWannaOpen: the arguments passed to the script (or the action with arguments) that is running. As in GM8, the whole
/// game has one set of them, so an event that a script sets off sees the script's arguments. The code_compile
/// functions of GM8.2's core extension count on that. (Upstream has a set in each Context.)
#[derive(Default)]
pub struct Arguments {
    /// There are always 16 arguments, regardless of `count`. The extra ones can be written and read under some
    /// circumstances.
    pub values: [Value; 16],

    /// Number of initialized arguments
    /// May only be 0-16 usually, but could theoretically go up to u32::max in corrupted gamedata
    pub count: usize,
}
