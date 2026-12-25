//! The network half of gm82buf.dll and gm82net.dll: sockets and web requests.
//!
//! IWannaOpen has no network permission and doesn't connect games to anything, so this does what the DLLs do on a
//! computer that isn't connected: connections fail, and nobody ever connects or sends anything. Games use these
//! functions to look for new versions, for online play and to talk to other programs, and all of them have to cope
//! with a missing connection.
//!
//! Written for IWannaOpen. What the functions give is taken from gm8runner (see buffers.rs).

use super::{real, text, Table};
use crate::{
    game::Game,
    gml::{self, Function, Value},
};

/// tcp_error and http_error
const FAILED: i32 = 5;

#[derive(Default)]
struct Socket {
    state: i32,
    /// What was written to it, which never goes away
    waiting: usize,
    closing: bool,
}

#[derive(Default)]
struct UdpSocket {
    /// 0 before it's started, 1 after that and 2 after an error
    state: i32,
    ttl: i32,
}

/// The functions that all kinds have, with the number in the first argument
impl<T: Default> Table<T> {
    fn create(&mut self) -> gml::Result<Value> {
        Ok(self.add(T::default()).into())
    }

    fn destroy(&mut self, args: &[Value]) -> gml::Result<Value> {
        Ok(self.remove(real(args, 0)).is_some().into())
    }

    fn exists(&self, args: &[Value]) -> gml::Result<Value> {
        Ok(self.get(real(args, 0)).is_some().into())
    }

    /// Asks one, or gives 0 if it doesn't exist
    fn ask(&self, args: &[Value], what: impl Fn(&T) -> i32) -> gml::Result<Value> {
        Ok(self.get(real(args, 0)).map_or(0, what).into())
    }

    /// Changes one, and gives whether it exists
    fn change(&mut self, args: &[Value], how: impl Fn(&mut T)) -> gml::Result<Value> {
        Ok(self.get_mut(real(args, 0)).map(how).is_some().into())
    }
}

#[derive(Default)]
pub struct State {
    sockets: Table<Socket>,
    /// Whether they listen
    listeners: Table<bool>,
    udp: Table<UdpSocket>,
    /// The states of web requests
    requests: Table<i32>,
}

pub fn lookup(sym: &str) -> Option<Function> {
    /// `on!(sockets, args => ...)`
    macro_rules! on {
        ($table:ident, $one:ident => $body:expr) => {
            |game, args| game.gm82.net.$table.change(args, |$one| $body)
        };
        ($table:ident ? $one:ident => $body:expr) => {
            |game, args| game.gm82.net.$table.ask(args, |$one| $body)
        };
    }
    let function: fn(&mut Game, &[Value]) -> gml::Result<Value> = match sym {
        "socket_create" => |game, _| game.gm82.net.sockets.create(),
        "socket_destroy" => |game, args| game.gm82.net.sockets.destroy(args),
        "socket_exists" => |game, args| game.gm82.net.sockets.exists(args),
        "socket_reset" => on!(sockets, socket => *socket = Socket::default()),
        "socket_connect" => on!(sockets, socket => *socket = Socket { state: FAILED, ..Default::default() }),
        "socket_get_state" => on!(sockets ? socket => socket.state),
        "socket_close" | "socket_shut_down" => on!(sockets, socket => socket.closing = true),
        "socket_update_read" | "socket_update_write" | "socket_receive" | "socket_send" => on!(sockets, _socket => ()),
        "socket_get_sending_size" | "socket_get_write_data_length" => on!(sockets ? socket => socket.waiting as i32),
        "socket_write_data" => |game, args| write(game, args, |length| length),
        "socket_write_message" => |game, args| {
            write(game, args, |length| match length {
                0..=0x7F => length + 1,
                0x80..=0x407F => length + 2,
                0x4080..=0x20407F => length + 3,
                _ => length + 4,
            })
        },
        "socket_write_message_delimiter" => |game, args| write(game, args, |length| length + 1),
        "socket_get_receiving_size"
        | "socket_get_read_data_length"
        | "socket_read_message"
        | "socket_read_message_delimiter" => |_, _| Ok(0.0.into()),
        // Reading nothing works
        "socket_read_data" => |game, args| {
            let exists = game.gm82.net.sockets.get(real(args, 0)).is_some();
            Ok(match game.gm82.buffers.get_mut(real(args, 1)) {
                Some(buffer) if exists && real(args, 2) as u32 == 0 => {
                    buffer.replace(Vec::new());
                    1.0
                },
                _ => 0.0,
            }
            .into())
        },
        "socket_get_peer_address" | "udpsocket_get_last_address" => |_, _| Ok("".into()),

        "listener_create" | "listeningsocket_create" => |game, _| game.gm82.net.listeners.create(),
        "listener_destroy" | "listeningsocket_destroy" => |game, args| game.gm82.net.listeners.destroy(args),
        "listener_exists" | "listeningsocket_exists" => |game, args| game.gm82.net.listeners.exists(args),
        "listener_start" | "listeningsocket_start_listening" => on!(listeners, listens => *listens = true),
        "listener_stop" | "listeningsocket_stop_listening" => on!(listeners, listens => *listens = false),
        "listener_is_active" | "listeningsocket_is_listening" => on!(listeners ? listens => (*listens).into()),
        "listener_pending" | "listeningsocket_can_accept" | "listener_accept" | "listeningsocket_accept" => {
            |_, _| Ok(0.0.into())
        },

        "udpsocket_create" => |game, _| game.gm82.net.udp.create(),
        "udpsocket_destroy" => |game, args| game.gm82.net.udp.destroy(args),
        "udpsocket_exists" => |game, args| game.gm82.net.udp.exists(args),
        "udpsocket_reset" => on!(udp, socket => *socket = UdpSocket::default()),
        // Windows' first limit for how many computers a packet goes through is 128
        "udpsocket_start" => on!(udp, socket => *socket = UdpSocket { state: 1, ttl: 128 }),
        "udpsocket_get_state" => on!(udp ? socket => socket.state),
        // Without a connection no name can be looked up, but numbers and this computer itself are fine
        "udpsocket_set_destination" => |game, args| {
            let address = text(args, 1);
            let known = address.eq_ignore_ascii_case(b"localhost")
                || address.iter().all(|c| c.is_ascii_digit() || *c == b'.')
                || address.contains(&b':');
            game.gm82.net.udp.change(args, |socket| {
                if !known {
                    socket.state = 2;
                }
            })
        },
        "udpsocket_send" => |game, args| {
            let ready = game.gm82.net.udp.get(real(args, 0)).map_or(false, |socket| socket.state == 1);
            Ok((ready && game.gm82.buffers.get(real(args, 1)).is_some()).into())
        },
        "udpsocket_receive" | "udpsocket_get_last_port" => |_, _| Ok(0.0.into()),
        "udpsocket_get_ttl" => on!(udp ? socket => socket.ttl),
        "udpsocket_set_ttl" => |game, args| {
            let ttl = super::int(real(args, 1)).clamp(1, 255);
            game.gm82.net.udp.change(args, |socket| {
                if socket.state == 1 {
                    socket.ttl = ttl;
                }
            })
        },
        "udpsocket_get_max_message_size" => on!(udp ? socket => if socket.state == 1 { 65507 } else { 0 }),

        "httprequest_create" => |game, _| game.gm82.net.requests.create(),
        "httprequest_destroy" => |game, args| game.gm82.net.requests.destroy(args),
        "httprequest_exists" => |game, args| game.gm82.net.requests.exists(args),
        "httprequest_reset" => on!(requests, state => *state = 0),
        "httprequest_connect" => on!(requests, state => *state = FAILED),
        "httprequest_get_state" => on!(requests ? state => *state),
        "httprequest_update"
        | "httprequest_set_request_header"
        | "httprequest_remove_request_header"
        | "httprequest_clear_request_headers"
        | "httprequest_set_post_parameter"
        | "httprequest_set_post_parameter_file"
        | "httprequest_remove_post_parameter"
        | "httprequest_clear_post_parameters" => on!(requests, _state => ()),
        "httprequest_get_status_code"
        | "httprequest_get_response_header_count"
        | "httprequest_get_message_body_length" => |_, _| Ok(0.0.into()),
        "httprequest_get_message_body_buffer" => |game, args| {
            let exists = game.gm82.net.requests.get(real(args, 0)).is_some();
            Ok(match game.gm82.buffers.get_mut(real(args, 1)) {
                Some(buffer) if exists => {
                    buffer.replace(Vec::new());
                    1.0
                },
                _ => 0.0,
            }
            .into())
        },
        "httprequest_get_status_message"
        | "httprequest_get_message_body"
        | "httprequest_find_response_header"
        | "httprequest_get_response_header_name"
        | "httprequest_get_response_header_value" => |_, _| Ok("".into()),
        "httprequest_urlencode" => {
            return Some(Function::Pure(|args| Ok(encode(text(args, 0), real(args, 1) >= 0.5).into())))
        },
        "httprequest_urldecode" => return Some(Function::Pure(|args| Ok(decode(text(args, 0)).into()))),
        _ => return None,
    };
    Some(Function::Engine(function))
}

/// Puts a buffer in what waits to be sent
fn write(game: &mut Game, args: &[Value], length: fn(usize) -> usize) -> gml::Result<Value> {
    let Some(data) = game.gm82.buffers.get(real(args, 1)).map(|buffer| buffer.data.len()) else { return Ok(0.0.into()) };
    game.gm82.net.sockets.change(args, |socket| {
        if !socket.closing && socket.state != FAILED {
            socket.waiting += length(data);
        }
    })
}

/// As it's done for addresses, or for what's sent in a form, where spaces are plus signs
fn encode(text: &[u8], form: bool) -> Vec<u8> {
    let mut encoded = Vec::with_capacity(text.len());
    for &c in text {
        match c {
            b'0'..=b'9' | b'A'..=b'Z' | b'a'..=b'z' | b'-' | b'_' | b'.' | b'~' => encoded.push(c),
            b' ' if form => encoded.push(b'+'),
            _ => encoded.extend(format!("%{:02X}", c).bytes()),
        }
    }
    encoded
}

fn decode(text: &[u8]) -> Vec<u8> {
    let mut decoded = Vec::with_capacity(text.len());
    let mut rest = text;
    while let Some((&c, after)) = rest.split_first() {
        rest = after;
        let digit = |i: usize| after.get(i).and_then(|&c| (c as char).to_digit(16));
        match (c, digit(0), digit(1)) {
            (b'%', Some(high), Some(low)) => {
                decoded.push((high << 4 | low) as u8);
                rest = &after[2..];
            },
            (b'+', ..) => decoded.push(b' '),
            _ => decoded.push(c),
        }
    }
    decoded
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_encoded() {
        assert_eq!(encode(b"a b/c~\xE3", false), b"a%20b%2Fc~%E3");
        assert_eq!(encode(b"a b", true), b"a+b");
        assert_eq!(decode(b"a+b%2Fc%zz%"), b"a b/c%zz%");
    }
}
