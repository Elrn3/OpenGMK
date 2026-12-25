//! The network, which isn't connected.

use super::functions;

const HANDLE: u32 = 0x1_0041;
const NAME_NOT_RESOLVED: u32 = 12007;
const NETWORK_DOWN: u32 = 10050;
const HOST_NOT_FOUND: u32 = 11001;
/// What functions of sockets return when they don't work
const NOTHING: u32 = u32::MAX;

/// The parts of an address: the scheme, the computer, the port, and the path with what comes after it
fn split_address(address: &str) -> Option<(&str, &str, u16, &str, &str)> {
    let (scheme, rest) = address.split_once("://")?;
    let (computer, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    let usual = if scheme.eq_ignore_ascii_case("https") { 443 } else { 80 };
    let (computer, port) = match computer.split_once(':') {
        Some((computer, port)) => (computer, port.parse().unwrap_or(usual)),
        None => (computer, usual),
    };
    let (path, more) = path.split_at(path.find(['?', '#']).unwrap_or(path.len()));
    Some((scheme, computer, port, path, more))
}

functions! { INTERNET_FUNCTIONS, stdcall, pc:
    InternetGetConnectedState(flags, _reserved) {
        if flags != 0 {
            pc.cpu.memory.set(flags, 0u32);
        }
        false
    }
    InternetOpenA(_agent, _how, _proxy, _bypass, _flags) { HANDLE }
    InternetConnectA(_internet, _server, _port, _user, _password, _service, _flags, _context) { HANDLE }
    InternetCloseHandle(_handle) { true }
    InternetSetOptionA(_handle, _option, _value, _length) { true }
    InternetReadFile(_handle, _buffer, _size, read) {
        pc.cpu.memory.set(read, 0u32);
        false
    }
    InternetWriteFile(_handle, _buffer, _size, written) {
        pc.cpu.memory.set(written, 0u32);
        false
    }
    InternetCanonicalizeUrlA(address, out, size, _flags) {
        let text = pc.ansi_text(address);
        let room = pc.cpu.memory.u32(size);
        let length = pc.put_text_or_length(out, room, &text, false);
        pc.cpu.memory.set(size, length);
        length < room
    }
    InternetCrackUrlA(address, length, _flags, out) {
        const HTTP: u32 = 3;
        let memory = &pc.cpu.memory;
        let bytes = if length == 0 { memory.text(address) } else { memory.slice(address, length as usize) };
        let text = String::from_utf8_lossy(bytes).into_owned();
        let Some((scheme, computer, port, path, more)) = split_address(&text) else { return 0.into() };
        let place = |part: &str| (part.as_ptr() as usize - text.as_ptr() as usize) as u32;
        let memory = &mut pc.cpu.memory;
        memory.set(out + 12, HTTP + u32::from(scheme.eq_ignore_ascii_case("https")));
        memory.set(out + 24, u32::from(port));
        for (at, part) in [(4, scheme), (16, computer), (28, ""), (36, ""), (44, path), (52, more)] {
            let (to, room) = (memory.u32(out + at), memory.u32(out + at + 4));
            if to != 0 && room as usize > part.len() {
                memory.write_text(to, part.as_bytes());
                memory.set(out + at + 4, part.len() as u32);
            } else if to == 0 && room != 0 {
                // It only wants to know where in the text this is
                memory.set(out + at, if part.is_empty() { 0 } else { address + place(part) });
                memory.set(out + at + 4, part.len() as u32);
            }
        }
        1
    }
    HttpOpenRequestA(_connection, _verb, _object, _version, _from, _accept, _flags, _context) { HANDLE }
    HttpSendRequestA(_request, _headers, _length, _data, _data_length) { pc.fail(NAME_NOT_RESOLVED, 0) }
    HttpSendRequestExA(_request, _in, _out, _flags, _context) { pc.fail(NAME_NOT_RESOLVED, 0) }
    HttpEndRequestA(_request, _out, _flags, _context) { pc.fail(NAME_NOT_RESOLVED, 0) }
    HttpEndRequestW(_request, _out, _flags, _context) { pc.fail(NAME_NOT_RESOLVED, 0) }
    HttpAddRequestHeadersA(_request, _headers, _length, _how) { true }
    HttpQueryInfoA(_request, _what, _out, _length, _index) { pc.fail(NAME_NOT_RESOLVED, 0) }
}

functions! { SOCKET_FUNCTIONS, stdcall, pc:
    WSAStartup(version, out) {
        pc.cpu.memory.fill(out, 400, 0);
        pc.cpu.memory.set(out, version as u16);
        pc.cpu.memory.set(out + 2, 0x202u16);
        0
    }
    WSACleanup() { 0 }
    WSAGetLastError() { pc.last_error() }
    WSASetLastError(error) { pc.set_last_error(error) }
    socket(_family, _kind, _protocol) { pc.fail(NETWORK_DOWN, NOTHING) }
    closesocket(_socket) { 0 }
    shutdown(_socket, _how) { 0 }
    bind(_socket, _address, _length) { pc.fail(NETWORK_DOWN, NOTHING) }
    listen(_socket, _count) { pc.fail(NETWORK_DOWN, NOTHING) }
    accept(_socket, _address, _length) { pc.fail(NETWORK_DOWN, NOTHING) }
    connect(_socket, _address, _length) { pc.fail(NETWORK_DOWN, NOTHING) }
    send(_socket, _data, _length, _flags) { pc.fail(NETWORK_DOWN, NOTHING) }
    sendto(_socket, _data, _length, _flags, _address, _size) { pc.fail(NETWORK_DOWN, NOTHING) }
    recv(_socket, _data, _length, _flags) { pc.fail(NETWORK_DOWN, NOTHING) }
    recvfrom(_socket, _data, _length, _flags, _address, _size) { pc.fail(NETWORK_DOWN, NOTHING) }
    select(_count, _read, _write, _errors, _time) { pc.fail(NETWORK_DOWN, NOTHING) }
    ioctlsocket(_socket, _command, _value) { pc.fail(NETWORK_DOWN, NOTHING) }
    getsockopt(_socket, _level, _name, _value, _length) { pc.fail(NETWORK_DOWN, NOTHING) }
    setsockopt(_socket, _level, _name, _value, _length) { pc.fail(NETWORK_DOWN, NOTHING) }
    getpeername(_socket, _address, _length) { pc.fail(NETWORK_DOWN, NOTHING) }
    getsockname(_socket, _address, _length) { pc.fail(NETWORK_DOWN, NOTHING) }
    __WSAFDIsSet(_socket, _set) { 0 }
    gethostname(out, size) {
        pc.put_text(out, size, "PC", false);
        0
    }
    gethostbyname(_name) { pc.fail(HOST_NOT_FOUND, 0) }
    gethostbyaddr(_address, _length, _kind) { pc.fail(HOST_NOT_FOUND, 0) }
    getaddrinfo(_name, _service, _hints, out) {
        pc.cpu.memory.set(out, 0u32);
        HOST_NOT_FOUND
    }
    freeaddrinfo(_list) {}
    WSAAddressToStringA(_address, _length, _protocol, _out, _size) { pc.fail(NETWORK_DOWN, NOTHING) }
    htonl(value) { value.swap_bytes() }
    ntohl(value) { value.swap_bytes() }
    htons(value) { u32::from((value as u16).swap_bytes()) }
    ntohs(value) { u32::from((value as u16).swap_bytes()) }
    inet_addr(text) {
        let text = pc.ansi_text(text);
        text.parse::<std::net::Ipv4Addr>().map_or(u32::MAX, |address| u32::from_le_bytes(address.octets()))
    }
    inet_ntoa(address) {
        let text = std::net::Ipv4Addr::from(address.to_le_bytes()).to_string();
        // (One that stays, as programs don't free it)
        pc.new_ansi_text(&text)
    }
}

#[cfg(test)]
mod tests {
    use super::split_address;

    #[test]
    fn addresses() {
        assert_eq!(split_address("http://a.b:8080/c/d?e=f"), Some(("http", "a.b", 8080, "/c/d", "?e=f")));
        assert_eq!(split_address("https://a.b"), Some(("https", "a.b", 443, "", "")));
        assert_eq!(split_address("a.b/c"), None);
    }
}
