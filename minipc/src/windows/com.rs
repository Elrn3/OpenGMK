//! Objects with methods, as Direct3D and DirectSound give them to programs.
//!
//! A program only knows the address of a block, which starts with the address of a list of the object's methods. What
//! the object really is, is kept in here or by the module that it belongs to.

use super::{d3d9, dsound, shaders, Function, Pc};
use crate::cpu::OUTSIDE;
use std::collections::HashMap;

pub(super) const NO_INTERFACE: u32 = 0x8000_4002;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Kind {
    Direct3D,
    Device,
    Texture,
    Surface,
    VertexBuffer,
    IndexBuffer,
    Declaration,
    VertexShader,
    PixelShader,
    StateBlock,
    SwapChain,
    Query,
    /// A block of memory from Direct3D's helpers, and the list of a shader's constants
    Block,
    Constants,
    Sound,
    SoundBuffer,
    SoundNotify,
}

/// The methods of each kind of object
const METHODS: &[(Kind, &[Function])] = &[
    (Kind::Direct3D, d3d9::DIRECT3D),
    (Kind::Device, d3d9::DEVICE),
    (Kind::Texture, d3d9::TEXTURE),
    (Kind::Surface, d3d9::SURFACE),
    (Kind::VertexBuffer, d3d9::BUFFER),
    (Kind::IndexBuffer, d3d9::BUFFER),
    (Kind::Declaration, d3d9::DECLARATION),
    (Kind::VertexShader, d3d9::SHADER),
    (Kind::PixelShader, d3d9::SHADER),
    (Kind::StateBlock, d3d9::STATE_BLOCK),
    (Kind::SwapChain, d3d9::SWAP_CHAIN),
    (Kind::Query, d3d9::QUERY),
    (Kind::Block, shaders::BLOCK),
    (Kind::Constants, shaders::CONSTANTS),
    (Kind::Sound, dsound::SOUND),
    (Kind::SoundBuffer, dsound::BUFFER),
    (Kind::SoundNotify, dsound::NOTIFY),
];

struct Object {
    kind: Kind,
    /// How many references the program has
    references: u32,
    /// How many times it's in use by other objects, such as a texture that's set for drawing
    uses: u32,
    /// An object that this one is a part of, and which is counted instead
    owner: Option<u32>,
}

#[derive(Default)]
pub(super) struct Objects {
    list: HashMap<u32, Object>,
    /// The addresses of the lists of methods, and the first method's place in `OUTSIDE`
    tables: HashMap<Kind, u32>,
    first: HashMap<Kind, usize>,
}

impl Objects {
    pub fn kind(&self, address: u32) -> Option<Kind> {
        self.list.get(&address).map(|object| object.kind)
    }

    /// The object that's counted for this one
    fn counted(&mut self, address: u32) -> Option<&mut Object> {
        let owner = self.list.get(&address)?.owner.unwrap_or(address);
        self.list.get_mut(&owner)
    }
}

impl Pc {
    pub(super) fn add_methods(&mut self) {
        for (kind, list) in METHODS {
            self.objects.first.insert(*kind, self.functions.len());
            self.functions.extend_from_slice(list);
        }
    }

    /// Makes an object that has one reference
    pub(super) fn new_object(&mut self, kind: Kind, owner: Option<u32>) -> u32 {
        let table = match self.objects.tables.get(&kind) {
            Some(&table) => table,
            None => {
                let first = self.objects.first[&kind];
                let count = METHODS.iter().find(|methods| methods.0 == kind).map_or(0, |methods| methods.1.len());
                let table = self.allocate(4 * count as u32);
                for n in 0..count as u32 {
                    self.cpu.memory.set(table + 4 * n, OUTSIDE.start + 4 * (first as u32 + n));
                }
                self.objects.tables.insert(kind, table);
                table
            },
        };
        let address = self.allocate_zeroed(16);
        self.cpu.memory.set(address, table);
        self.objects.list.insert(address, Object { kind, references: 1, uses: 0, owner });
        address
    }

    /// Forgets about an object that's a part of another one
    pub(super) fn remove_object(&mut self, address: u32) {
        if self.objects.list.remove(&address).is_some() {
            self.free(address);
        }
    }

    pub(super) fn add_reference(&mut self, address: u32) -> u32 {
        self.objects.counted(address).map_or(0, |object| {
            object.references += 1;
            object.references
        })
    }

    pub(super) fn release(&mut self, address: u32) -> u32 {
        let Some(object) = self.objects.counted(address) else { return 0 };
        object.references = object.references.saturating_sub(1);
        let left = object.references;
        self.drop_if_unused(address);
        left
    }

    /// Another object uses this one from now on, or doesn't any more. 0 isn't any object.
    pub(super) fn use_object(&mut self, address: u32, on: bool) {
        if let Some(object) = self.objects.counted(address) {
            object.uses = if on { object.uses + 1 } else { object.uses.saturating_sub(1) };
            self.drop_if_unused(address);
        }
    }

    fn drop_if_unused(&mut self, address: u32) {
        let address = self.objects.list.get(&address).and_then(|object| object.owner).unwrap_or(address);
        let Some(object) = self.objects.list.get(&address).filter(|object| object.references == 0 && object.uses == 0)
        else {
            return
        };
        match object.kind {
            Kind::Sound | Kind::SoundBuffer | Kind::SoundNotify => self.drop_sound(address),
            Kind::Block | Kind::Constants => self.drop_block(address),
            _ => self.drop_graphics(address),
        }
        self.remove_object(address);
    }

    /// QueryInterface for objects that only are what they are
    pub(super) fn query_interface(&mut self, this: u32, id: u32, out: u32) -> u32 {
        /// What every object is
        const UNKNOWN: [u32; 4] = [0, 0, 0xc0, 0x4600_0000];
        if [0, 1, 2, 3].map(|n| self.cpu.memory.u32(id + 4 * n)) == UNKNOWN {
            self.add_reference(this);
            self.cpu.memory.set(out, this);
            return 0
        }
        self.cpu.memory.set(out, 0u32);
        NO_INTERFACE
    }
}
