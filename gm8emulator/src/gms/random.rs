//! GameMaker: Studio's random functions, where they differ from GameMaker 8's (IWannaOpen).
//!
//! The generator itself is in gml/rand.rs (WELL512a). What each function takes from it was found by running a test
//! game in the real runner (GameMaker: Studio 1.4.1804): random and random_range use one 32-bit value, irandom and
//! irandom_range two, choose one value modulo the number of choices, and ds_list_shuffle swaps two places picked the
//! same way, eight times per item.

use super::{
    kernel::Function,
    vm::{error, Var},
};
use crate::{
    game::Game,
    gml::{self, Context},
};

/// random_set_seed's number as the 32-bit seed: cut to a whole number, then wrapped (-1 is 4294967295)
fn seed_of(value: f64) -> u32 {
    value.trunc() as i64 as u32
}

fn random_set_seed(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let seed = seed_of(args.first().map_or(Ok(0.0), Var::real)?);
    game.rand.set_seed(seed as i32);
    Ok(Var::Real(0.0))
}

fn random_get_seed(game: &mut Game, _: &mut Context, _: Vec<Var>) -> gml::Result<Var> {
    Ok(Var::Real(f64::from(game.rand.seed() as u32)))
}

fn choose(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    if args.is_empty() {
        return Ok(Var::Real(0.0))
    }
    let pick = game.rand.next_u32() as usize % args.len();
    Ok(args[pick].clone())
}

fn ds_list_shuffle(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let id = args.first().map_or(Ok(-1), Var::int)? as i32;
    let len = match game.lists.get(id) {
        Some(list) => list.len(),
        None => return Err(error(format!("ds_list {} doesn't exist", id))),
    };
    if len > 0 {
        for _ in 0..len * 8 {
            let a = game.rand.next_u32() as usize % len;
            let b = game.rand.next_u32() as usize % len;
            if let Some(list) = game.lists.get_mut(id) {
                list.swap(a, b);
            }
            super::ds::swap_list_marks(game, id, a, b);
        }
    }
    Ok(Var::Real(0.0))
}

/// The random function with this name, if GameMaker: Studio's works differently from OpenGMK's
pub fn find(name: &str) -> Option<Function> {
    Some(Function(match name {
        "random_set_seed" => random_set_seed,
        "random_get_seed" => random_get_seed,
        "choose" => choose,
        "ds_list_shuffle" => ds_list_shuffle,
        _ => return None,
    }))
}

#[cfg(test)]
mod tests {
    use crate::gml::rand::Random;

    /// The first values GameMaker: Studio 1.4.1804 gave for a few seeds, and its first irandom(9) results for seed 1
    #[test]
    fn matches_the_real_runner() {
        let mut r = Random::gms(0);
        assert_eq!([r.next_u32(), r.next_u32(), r.next_u32()], [0xcdc05dcf, 0xf6780aef, 0x41457df1]);
        r.set_seed(-1);
        assert_eq!(r.next_u32(), 0x9720e69d);
        r.set_seed(12345);
        assert_eq!(r.next_u32(), 0x6645f496);
        r.set_seed(1);
        let got: Vec<u64> = (0..12).map(|_| r.gms_int(10)).collect();
        assert_eq!(got, [8, 3, 9, 0, 0, 4, 0, 2, 9, 3, 3, 2]);
        assert_eq!(r.next(1.0).to_bits(), 0x3fe74806fdc00000);
    }
}
