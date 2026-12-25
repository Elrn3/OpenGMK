//! What GameMaker: Studio games find when they look for the web (IWannaOpen).
//!
//! The app never goes online, so games see a computer that has no network: no pages are opened, and every request
//! fails. A game hears of that in its HTTP event (Other 62) in the next frame.

use super::{
    kernel::{self, Function},
    vm::Var,
};
use crate::{
    game::Game,
    gml::{self, ds, ev, Context, Value},
    handleman::HandleManager,
};

#[derive(Default)]
pub struct State {
    /// The requests made since the last frame: their numbers and addresses
    requests: Vec<(i32, gml::String)>,
    next_request: i32,
    /// The map that says what the event that's running is about, which async_load names
    pub event_map: Option<i32>,
}

pub fn find(name: &str) -> Option<Function> {
    Some(Function(match name {
        "http_get" | "http_get_file" | "http_post_string" | "http_request" => request,
        "url_open" | "url_open_ext" | "url_open_full" | "os_is_network_connected" => nothing,
        _ => return None,
    }))
}

fn nothing(_: &mut Game, _: &mut Context, _: Vec<Var>) -> gml::Result<Var> {
    Ok(Var::Real(0.0))
}

/// (address, …): the number of the request
fn request(game: &mut Game, context: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let address = kernel::text(game, context, args.first())?;
    let Some(web) = game.gms.as_mut().map(|runner| &mut runner.state.web) else { return Ok(Var::Real(-1.0)) };
    let id = web.next_request;
    web.next_request += 1;
    web.requests.push((id, address));
    Ok(Var::Real(id.into()))
}

impl Game {
    /// Runs the HTTP event for each request made before this frame
    pub fn gms_web_events(&mut self) -> gml::Result<()> {
        let requests = match self.gms.as_mut() {
            Some(runner) => std::mem::take(&mut runner.state.web.requests),
            None => return Ok(()),
        };
        for (id, address) in requests {
            let text = |s: &str| Value::from(s);
            let map = ds::Map { keys: Vec::new(), values: Vec::new() };
            let handle = self.maps.put(map);
            super::ds::set_legacy_map(self, handle, false);
            if let Some(map) = self.maps.get_mut(handle) {
                for (key, value) in [
                    ("id", Value::from(id)),
                    ("status", Value::from(-1)),
                    ("result", text("")),
                    ("url", Value::Str(address)),
                    ("http_status", Value::from(0)),
                ] {
                    super::ds::map_set(map, text(key), value, true);
                }
            }
            self.set_event_map(Some(handle));
            let result = self.gms_phase(|game| game.run_object_event(ev::OTHER, 62, None));
            self.set_event_map(None);
            self.maps.remove(handle);
            result?;
        }
        Ok(())
    }

    fn set_event_map(&mut self, map: Option<i32>) {
        if let Some(runner) = self.gms.as_mut() {
            runner.state.web.event_map = map;
        }
    }
}
