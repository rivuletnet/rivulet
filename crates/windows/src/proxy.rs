//! The proxy settings of the current user, which Windows calls Internet
//! options: browsers and most programs follow them.
use crate::{net::wide, net::wide_string, system::succeeded};
use std::{io, net::SocketAddr, ptr};
use windows_sys::Win32::{
    Foundation::GlobalFree,
    Networking::WinInet::{
        INTERNET_OPTION_PER_CONNECTION_OPTION, INTERNET_OPTION_REFRESH,
        INTERNET_OPTION_SETTINGS_CHANGED, INTERNET_PER_CONN_AUTOCONFIG_URL,
        INTERNET_PER_CONN_FLAGS, INTERNET_PER_CONN_FLAGS_UI, INTERNET_PER_CONN_OPTION_LISTW,
        INTERNET_PER_CONN_OPTIONW, INTERNET_PER_CONN_OPTIONW_0, INTERNET_PER_CONN_PROXY_BYPASS,
        INTERNET_PER_CONN_PROXY_SERVER, InternetQueryOptionW, InternetSetOptionW,
        PROXY_TYPE_AUTO_DETECT, PROXY_TYPE_AUTO_PROXY_URL, PROXY_TYPE_DIRECT, PROXY_TYPE_PROXY,
    },
};

/// The settings for every connection that is not a dial-up or VPN entry of
/// its own.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ProxySettings {
    /// Whether [`ProxySettings::server`] is used.
    pub manual: bool,
    /// `host:port` for everything, or `scheme=host:port` separated by `;`.
    pub server: Option<String>,
    /// Hosts reached directly, separated by `;`.
    pub bypass: Option<String>,
    /// Whether [`ProxySettings::script_url`] is used.
    pub script: bool,
    /// Where the proxy auto-config script is.
    pub script_url: Option<String>,
    /// Whether the network is asked for a script (WPAD).
    pub detect: bool,
}

const STRINGS: [u32; 3] = [
    INTERNET_PER_CONN_PROXY_SERVER,
    INTERNET_PER_CONN_PROXY_BYPASS,
    INTERNET_PER_CONN_AUTOCONFIG_URL,
];

fn list(options: &mut [INTERNET_PER_CONN_OPTIONW]) -> INTERNET_PER_CONN_OPTION_LISTW {
    INTERNET_PER_CONN_OPTION_LISTW {
        dwSize: size_of::<INTERNET_PER_CONN_OPTION_LISTW>() as u32,
        pszConnection: ptr::null_mut(),
        dwOptionCount: options.len() as u32,
        dwOptionError: 0,
        pOptions: options.as_mut_ptr(),
    }
}

impl ProxySettings {
    /// The settings now.
    pub fn read() -> io::Result<Self> {
        let option = |option| INTERNET_PER_CONN_OPTIONW {
            dwOption: option,
            Value: INTERNET_PER_CONN_OPTIONW_0 {
                pszValue: ptr::null_mut(),
            },
        };
        let mut options = [
            option(INTERNET_PER_CONN_FLAGS_UI),
            option(STRINGS[0]),
            option(STRINGS[1]),
            option(STRINGS[2]),
        ];
        let mut list = list(&mut options);
        let mut size = list.dwSize;
        // SAFETY: the list and its options are writable and live through the
        // call; a null session asks for the user's settings.
        succeeded(unsafe {
            InternetQueryOptionW(
                ptr::null(),
                INTERNET_OPTION_PER_CONNECTION_OPTION,
                (&raw mut list).cast(),
                &mut size,
            )
        })?;
        // SAFETY: the first option is a number.
        let flags = unsafe { options[0].Value.dwValue };
        let [server, bypass, script_url] = [1, 2, 3].map(|i| {
            // SAFETY: the others are strings.
            let text = unsafe { options[i].Value.pszValue };
            if text.is_null() {
                return None;
            }
            // SAFETY: a NUL-terminated string the call allocated for us.
            let value = unsafe { wide_string(text) };
            // SAFETY: as above; it is not used after this.
            unsafe { GlobalFree(text.cast()) };
            Some(value).filter(|v| !v.is_empty())
        });
        Ok(Self {
            manual: flags & PROXY_TYPE_PROXY != 0,
            server,
            bypass,
            script: flags & PROXY_TYPE_AUTO_PROXY_URL != 0,
            script_url,
            detect: flags & PROXY_TYPE_AUTO_DETECT != 0,
        })
    }

    /// Makes these the settings and tells running programs.
    pub fn write(&self) -> io::Result<()> {
        let mut flags = PROXY_TYPE_DIRECT;
        for (on, flag) in [
            (self.manual, PROXY_TYPE_PROXY),
            (self.script, PROXY_TYPE_AUTO_PROXY_URL),
            (self.detect, PROXY_TYPE_AUTO_DETECT),
        ] {
            if on {
                flags |= flag;
            }
        }
        let text = |text: &Option<String>| wide(text.as_deref().unwrap_or_default());
        let mut texts = [
            text(&self.server)?,
            text(&self.bypass)?,
            text(&self.script_url)?,
        ];
        let mut options = vec![INTERNET_PER_CONN_OPTIONW {
            dwOption: INTERNET_PER_CONN_FLAGS,
            Value: INTERNET_PER_CONN_OPTIONW_0 { dwValue: flags },
        }];
        for (option, text) in STRINGS.into_iter().zip(&mut texts) {
            options.push(INTERNET_PER_CONN_OPTIONW {
                dwOption: option,
                Value: INTERNET_PER_CONN_OPTIONW_0 {
                    pszValue: text.as_mut_ptr(),
                },
            });
        }
        let list = list(&mut options);
        // SAFETY: the list, its options and their strings live through the
        // call; a null session sets the user's settings.
        succeeded(unsafe {
            InternetSetOptionW(
                ptr::null(),
                INTERNET_OPTION_PER_CONNECTION_OPTION,
                (&raw const list).cast(),
                list.dwSize,
            )
        })?;
        for notice in [INTERNET_OPTION_SETTINGS_CHANGED, INTERNET_OPTION_REFRESH] {
            // SAFETY: these options take no data.
            succeeded(unsafe { InternetSetOptionW(ptr::null(), notice, ptr::null(), 0) })?;
        }
        Ok(())
    }

    /// The host and port `scheme` goes to with [`ProxySettings::manual`] on.
    pub fn server_for(&self, scheme: &str) -> Option<(String, Option<u16>)> {
        let server = self.server.as_deref()?;
        let entry = if server.contains('=') {
            server
                .split([';', ' '])
                .filter_map(|entry| entry.split_once('='))
                .find(|(name, _)| name.trim().eq_ignore_ascii_case(scheme))?
                .1
        } else if scheme == "socks" {
            // One server for everything is an HTTP proxy.
            return None;
        } else {
            server
        };
        let entry = entry.trim();
        let entry = entry.split_once("://").map_or(entry, |(_, rest)| rest);
        if let Ok(address) = entry.parse::<SocketAddr>() {
            return Some((address.ip().to_string(), Some(address.port())));
        }
        Some(match entry.rsplit_once(':') {
            Some((host, port)) if port.parse::<u16>().is_ok() => {
                (host.to_owned(), port.parse().ok())
            }
            _ => (entry.to_owned(), None),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_current_settings() {
        ProxySettings::read().unwrap();
    }

    #[test]
    fn finds_the_server_of_a_scheme() {
        let with = |server: &str| ProxySettings {
            server: Some(server.into()),
            ..ProxySettings::default()
        };
        let local = Some(("127.0.0.1".to_owned(), Some(7890)));
        let all = with("127.0.0.1:7890");
        assert_eq!(all.server_for("http"), local);
        assert_eq!(all.server_for("https"), local);
        assert_eq!(all.server_for("socks"), None);
        let each = with("http=proxy.test:80;HTTPS=http://127.0.0.1:7890;socks=[::1]:1080");
        assert_eq!(
            each.server_for("http"),
            Some(("proxy.test".into(), Some(80)))
        );
        assert_eq!(each.server_for("https"), local);
        assert_eq!(each.server_for("socks"), Some(("::1".into(), Some(1080))));
        assert_eq!(each.server_for("ftp"), None);
        assert_eq!(
            with("proxy.test").server_for("http"),
            Some(("proxy.test".into(), None))
        );
    }
}
