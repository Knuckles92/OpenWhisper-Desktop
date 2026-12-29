//! Active IPv4 interfaces for the desktop's local service discovery.

use std::net::Ipv4Addr;

#[derive(Debug, Clone)]
pub struct Interface {
    pub name: String,
    pub description: String,
    pub address: Ipv4Addr,
    pub prefix: u8,
    pub if_type: Option<u32>,
    pub point_to_point: bool,
}

#[cfg(windows)]
#[allow(unsafe_code)]
#[must_use]
pub fn ipv4_interfaces() -> Vec<Interface> {
    use std::mem::size_of;
    use windows_sys::Win32::Foundation::ERROR_BUFFER_OVERFLOW;
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST,
        GetAdaptersAddresses, IF_TYPE_PPP, IF_TYPE_SOFTWARE_LOOPBACK, IP_ADAPTER_ADDRESSES_LH,
    };
    use windows_sys::Win32::NetworkManagement::Ndis::IfOperStatusUp;
    use windows_sys::Win32::Networking::WinSock::{AF_INET, SOCKADDR_IN};

    // SAFETY: The caller passes only NUL-terminated strings from a live adapter buffer.
    unsafe fn label(p: *const u16) -> String {
        if p.is_null() {
            return String::new();
        }
        let mut n = 0;
        // SAFETY: Windows owns the string layout, the buffer is retained until copying finishes.
        unsafe {
            while *p.add(n) != 0 {
                n += 1;
            }
            String::from_utf16_lossy(std::slice::from_raw_parts(p, n))
        }
    }

    let mut out = Vec::new();
    let mut bytes = 15_000u32;
    for _ in 0..3 {
        // Use the adapter type for alignment. Windows may report that the
        // required size grew between successive calls when an interface changed.
        let mut buffer = vec![
            IP_ADAPTER_ADDRESSES_LH::default();
            (bytes as usize).div_ceil(size_of::<IP_ADAPTER_ADDRESSES_LH>())
        ];
        let mut next = buffer.as_mut_ptr();
        // SAFETY: The aligned buffer covers at least `bytes` writable bytes.
        let code = unsafe {
            GetAdaptersAddresses(
                AF_INET.into(),
                GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER,
                std::ptr::null(),
                next,
                &mut bytes,
            )
        };
        if code == ERROR_BUFFER_OVERFLOW {
            continue;
        }
        if code != 0 {
            break;
        }
        // SAFETY: Successful enumeration supplies linked records in the live buffer.
        // Check socket type and length before reading each IPv4 address.
        unsafe {
            while let Some(adapter) = next.as_ref() {
                next = adapter.Next;
                if adapter.OperStatus != IfOperStatusUp
                    || adapter.IfType == IF_TYPE_SOFTWARE_LOOPBACK
                {
                    continue;
                }
                let mut addr = adapter.FirstUnicastAddress;
                while let Some(item) = addr.as_ref() {
                    addr = item.Next;
                    let socket = item.Address;
                    if socket.iSockaddrLength < size_of::<SOCKADDR_IN>() as i32
                        || socket.lpSockaddr.is_null()
                        || (*socket.lpSockaddr).sa_family != AF_INET
                    {
                        continue;
                    }
                    let ip = (*socket.lpSockaddr.cast::<SOCKADDR_IN>())
                        .sin_addr
                        .S_un
                        .S_addr;
                    out.push(Interface {
                        address: Ipv4Addr::from(ip.to_ne_bytes()),
                        name: label(adapter.FriendlyName),
                        description: label(adapter.Description),
                        prefix: item.OnLinkPrefixLength,
                        if_type: Some(adapter.IfType),
                        point_to_point: adapter.IfType == IF_TYPE_PPP,
                    });
                }
            }
        }
        break;
    }
    out
}

#[cfg(unix)]
#[allow(unsafe_code)]
#[must_use]
pub fn ipv4_interfaces() -> Vec<Interface> {
    let mut head = std::ptr::null_mut();
    let mut result = Vec::new();
    // SAFETY: getifaddrs initializes head on success. Keep its list alive until
    // all strings and IPv4 values have been copied, then release it exactly once.
    unsafe {
        if libc::getifaddrs(&mut head) != 0 {
            return result;
        }
        let mut next = head;
        while let Some(record) = next.as_ref() {
            next = record.ifa_next;
            if record.ifa_flags & libc::IFF_UP as u32 == 0
                || record.ifa_flags & libc::IFF_LOOPBACK as u32 != 0
                || record.ifa_name.is_null()
                || record.ifa_addr.is_null()
                || (*record.ifa_addr).sa_family as i32 != libc::AF_INET
            {
                continue;
            }
            let ip = (*record.ifa_addr.cast::<libc::sockaddr_in>())
                .sin_addr
                .s_addr;
            let prefix = if record.ifa_netmask.is_null() {
                0
            } else {
                (*record.ifa_netmask.cast::<libc::sockaddr_in>())
                    .sin_addr
                    .s_addr
                    .count_ones() as u8
            };
            result.push(Interface {
                name: std::ffi::CStr::from_ptr(record.ifa_name)
                    .to_string_lossy()
                    .into_owned(),
                address: Ipv4Addr::from(ip.to_ne_bytes()),
                description: String::new(),
                if_type: None,
                prefix,
                point_to_point: record.ifa_flags & libc::IFF_POINTOPOINT as u32 != 0,
            });
        }
        libc::freeifaddrs(head);
    }
    result
}

#[cfg(not(any(windows, unix)))]
#[must_use]
pub fn ipv4_interfaces() -> Vec<Interface> {
    Vec::new()
}
