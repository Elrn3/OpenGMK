//! Helpers for Direct3D: loading pictures, and compiling shaders (which is done in `shaders`).

use super::{com, d3d9, functions, host::Pixels, Pc, Reply, Then, GAME_FOLDER};
use crate::{dds, pe::Name};

const OK: u32 = 0;
const INVALID_DATA: u32 = 0x8876_0b59;
const DLL: &str = "D3DX9_43.dll";
/// The part of a filter's number that says that colors have to be dithered. The usual filter does that.
const DITHER: u32 = 0x8_0000;
const USUAL_FILTER: u32 = u32::MAX;

/// A size that isn't given is the picture's own one, rounded up to a power of two with the first of these
const ROUNDED: u32 = u32::MAX;
const AS_IT_IS: [u32; 3] = [0, u32::MAX - 1, u32::MAX - 2];

impl Pc {
    /// Reads the contents of a picture file
    fn picture(&mut self, file: &[u8], filter: u32) -> Option<Pixels> {
        dds::read(file, filter & DITHER != 0).or_else(|| self.host.decode(file))
    }

    /// Tells the program about a picture that it has given
    fn write_image_information(&mut self, out: u32, file: &[u8], width: u32, height: u32) {
        const TEXTURE: u32 = 3;
        let kind = match file {
            [b'B', b'M', ..] => 0,
            [0xff, 0xd8, ..] => 1,
            [b'D', b'D', b'S', ..] => 4,
            // PNG
            _ => 3,
        };
        if out != 0 {
            for (n, value) in (0..).zip([width, height, 1, 1, d3d9::A8R8G8B8, TEXTURE, kind]) {
                self.cpu.memory.set(out + 4 * n, value);
            }
        }
    }

    /// Makes a texture from the contents of a picture file
    fn texture_from(&mut self, file: &[u8], asked: [u32; 6], filter: u32, information: u32, out: u32) -> u32 {
        let [width, height, levels, usage, format, pool] = asked;
        let Some(picture) = self.picture(file, filter) else {
            self.log(format_args!("a picture of {} bytes can't be read: {:x?}", file.len(), file.get(..16)));
            return INVALID_DATA
        };
        let size = |asked: u32, own: u32| match asked {
            ROUNDED => own.next_power_of_two(),
            _ if AS_IT_IS.contains(&asked) => own,
            _ => asked,
        };
        let (width, height) = (size(width, picture.width), size(height, picture.height));
        self.note(format_args!(
            "a picture of {}x{} becomes a texture of {}x{} ({:x?})",
            picture.width, picture.height, width, height, asked
        ));
        let mut pixels = picture.rgba;
        for pixel in pixels.chunks_exact_mut(4) {
            pixel.swap(0, 2);
        }
        if (width, height) != (picture.width, picture.height) {
            pixels = stretch(&pixels, (picture.width, picture.height), (width, height));
        }
        const DEFAULT: [u32; 2] = [0, u32::MAX];
        let levels = if DEFAULT.contains(&levels) { 1 } else { levels };
        let format = if DEFAULT.contains(&format) { d3d9::A8R8G8B8 } else { format };
        let texture = self.new_texture(width, height, levels, usage, format, pool);
        self.fill_texture(texture, &pixels);
        self.write_image_information(information, file, picture.width, picture.height);
        self.cpu.memory.set(out, texture);
        OK
    }

    /// Lets the DLL that comes with the program do it, which runs on the PC like the program itself
    fn hand_over(&mut self, name: &str) -> Reply {
        let find = |pc: &Self| {
            let dll = pc.modules.iter().find(|module| module.file.eq_ignore_ascii_case(DLL))?;
            dll.export(&Name::Text(name.into()))
        };
        if let Some(function) = find(self) {
            return Reply::Jump(function)
        }
        // It has to be started first. The arguments stay where they are until then.
        let Some(start) = self.start_file(&format!("{}\\{}", GAME_FOLDER, DLL)) else {
            self.log(format_args!("the program needs {} to compile its shaders", DLL));
            return INVALID_DATA.into()
        };
        let function = find(self);
        after(self, start, move |_| function.map_or(INVALID_DATA.into(), Reply::Jump))
    }
}

/// Goes on with `then` once a reply is finished
fn after(pc: &mut Pc, reply: Reply, then: impl FnOnce(&mut Pc) -> Reply + 'static) -> Reply {
    match reply {
        Reply::Call(function, arguments, next) => {
            let next: Then = Box::new(move |pc, value| {
                let reply = next(pc, value);
                after(pc, reply, then)
            });
            Reply::Call(function, arguments, next)
        },
        _ => then(pc),
    }
}

/// Changes the size of a picture
fn stretch(pixels: &[u8], from: (u32, u32), to: (u32, u32)) -> Vec<u8> {
    let place = |n: u32, from: u32, to: u32| {
        // The middle of the pixel, on the other picture
        let at = ((n as f32 + 0.5) * from as f32 / to as f32 - 0.5).clamp(0.0, (from - 1) as f32);
        let first = at as u32;
        (first, (first + 1).min(from - 1), at - first as f32)
    };
    let mut out = Vec::with_capacity((to.0 * to.1 * 4) as usize);
    for y in 0..to.1 {
        let (top, bottom, down) = place(y, from.1, to.1);
        for x in 0..to.0 {
            let (left, right, along) = place(x, from.0, to.0);
            for channel in 0..4 {
                let pixel = |x: u32, y: u32| f32::from(pixels[((y * from.0 + x) * 4 + channel) as usize]);
                let upper = pixel(left, top) * (1.0 - along) + pixel(right, top) * along;
                let lower = pixel(left, bottom) * (1.0 - along) + pixel(right, bottom) * along;
                out.push((upper * (1.0 - down) + lower * down + 0.5) as u8);
            }
        }
    }
    out
}

functions! { FUNCTIONS, stdcall, pc:
    D3DXGetImageInfoFromFileInMemory(data, size, out) {
        let file = pc.cpu.memory.slice(data, size as usize).to_vec();
        match pc.picture(&file, USUAL_FILTER) {
            Some(picture) => {
                pc.write_image_information(out, &file, picture.width, picture.height);
                OK
            },
            None => INVALID_DATA,
        }
    }
    D3DXCreateTextureFromFileInMemory(_device, data, size, out) {
        let file = pc.cpu.memory.slice(data, size as usize).to_vec();
        pc.texture_from(&file, [ROUNDED, ROUNDED, 0, 0, 0, 1], USUAL_FILTER, 0, out)
    }
    D3DXCreateTextureFromFileInMemoryEx(
        _device, data, size, width, height, levels, usage, format, pool, filter, _mip_filter, _key, information,
        _palette, out
    ) {
        let file = pc.cpu.memory.slice(data, size as usize).to_vec();
        pc.texture_from(&file, [width, height, levels, usage, format, pool], filter, information, out)
    }
    D3DXCreateTextureFromFileW(_device, path, out) {
        let path = pc.wide_text(path);
        match pc.read_file(&path) {
            Some(file) => pc.texture_from(&file, [ROUNDED, ROUNDED, 0, 0, 0, 1], USUAL_FILTER, 0, out),
            None => {
                pc.note(format_args!("there's no picture {}", path));
                INVALID_DATA
            },
        }
    }
    D3DXGetVertexShaderProfile(_device) { pc.profile("vs_3_0") }
    D3DXGetPixelShaderProfile(_device) { pc.profile("ps_3_0") }
    D3DXCompileShader(
        source, length, _defines, _include, _function, profile, _flags, shader, errors, constants
    ) {
        if errors != 0 {
            pc.cpu.memory.set(errors, 0u32);
        }
        let pixel = pc.cpu.memory.text(profile).starts_with(b"ps");
        match pc.compile(source, length, pixel, shader, constants) {
            Some(result) => result.into(),
            None => {
                pc.log(format_args!("a shader isn't one that GameMaker has translated"));
                pc.hand_over("D3DXCompileShader")
            },
        }
    }
    D3DXCreateBuffer(size, out) {
        let buffer = pc.new_buffer(size);
        pc.cpu.memory.set(out, buffer);
        OK
    }
    D3DXSaveSurfaceToFileW(_path, _format, _surface, _palette, _part) { com::NO_INTERFACE }
}

impl Pc {
    /// The names of the best shaders that there can be
    fn profile(&mut self, name: &'static str) -> u32 {
        match self.kernel.names.get(name) {
            Some(&address) => address,
            None => {
                let address = self.new_ansi_text(name);
                self.kernel.names.insert(name, address);
                address
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::stretch;

    #[test]
    fn sizes() {
        let gray = |values: &[u8]| values.iter().flat_map(|&value| [value; 4]).collect::<Vec<_>>();
        assert_eq!(stretch(&gray(&[0, 100]), (2, 1), (4, 1)), gray(&[0, 25, 75, 100]));
        assert_eq!(stretch(&gray(&[7, 9]), (1, 2), (1, 2)), gray(&[7, 9]));
    }
}
