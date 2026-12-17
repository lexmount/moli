use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

// curl 8.22 limits config-win32.h to old Visual Studio project builds.
// curl-sys builds libcurl directly with cc, so reuse the platform settings
// as curl_config.h without the build-system guard.
fn write_windows_config(dst: &Path) {
    let config = fs::read_to_string("curl/lib/config-win32.h").unwrap();
    let mut lines = config.lines();
    let mut output = String::new();
    let mut removed_version_guard = false;

    while let Some(line) = lines.next() {
        if line == "#if !defined(_MSC_VER) || _MSC_VER > 1800" {
            assert_eq!(
                lines.next(),
                Some(
                    "#error This manual configuration requires MSVC 2010-2013 (IDE Project builds)"
                )
            );
            assert_eq!(lines.next(), Some("#endif"));
            removed_version_guard = true;
            continue;
        }

        output.push_str(line);
        output.push('\n');
    }

    assert!(removed_version_guard);
    fs::write(dst.join("curl_config.h"), output).unwrap();
}

fn main() {
    println!("cargo:rerun-if-changed=curl");
    println!(
        "cargo:rustc-check-cfg=cfg(\
            link_brotli,\
            libcurl_vendored,\
            link_libnghttp2,\
            link_libz,\
            link_openssl,\
        )"
    );
    let target = env::var("TARGET").unwrap();
    let windows = target.contains("windows");
    let windows_unicode = windows && cfg!(feature = "windows-unicode");

    if cfg!(feature = "mesalink") {
        println!("cargo:warning=MesaLink support has been removed as of curl 7.82.0, will use default TLS backend instead.");
    }

    // This feature trumps all others, and is largely set by rustbuild to force
    // usage of the system library to ensure that we're always building an
    // ABI-compatible Cargo.
    if cfg!(feature = "force-system-lib-on-osx") && target.contains("apple") {
        return println!("cargo:rustc-flags=-l curl");
    }

    // Probe for a system libcurl unless the requested features require a bundled build.
    if !cfg!(feature = "static-curl") && !windows_unicode {
        // OSX ships libcurl by default, so we just use that version
        // so long as it has the right features enabled.
        if target.contains("apple") && (!cfg!(feature = "http2") || curl_config_reports_http2()) {
            return println!("cargo:rustc-flags=-l curl");
        }

        // Next, fall back and try to use pkg-config if its available.
        if windows {
            if try_vcpkg() {
                return;
            }
        } else if try_pkg_config() {
            return;
        }
    }

    // Moli vendors the curl sources (no submodule), so there is nothing to
    // initialise here.

    let dst = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let include = dst.join("include");
    let build = dst.join("build");
    if windows {
        write_windows_config(&dst);
    }
    println!("cargo:root={}", dst.display());
    println!("cargo:include={}", include.display());
    println!("cargo:static=1");
    println!("cargo:rustc-cfg=libcurl_vendored");
    fs::create_dir_all(include.join("curl")).unwrap();

    for header in [
        "curl.h",
        "curlver.h",
        "easy.h",
        "options.h",
        "header.h",
        "mprintf.h",
        "multi.h",
        "stdcheaders.h",
        "system.h",
        "urlapi.h",
        "typecheck-gcc.h",
        "websockets.h",
    ]
    .iter()
    {
        fs::copy(
            format!("curl/include/curl/{}", header),
            include.join("curl").join(header),
        )
        .unwrap();
    }

    let pkgconfig = dst.join("lib/pkgconfig");
    fs::create_dir_all(&pkgconfig).unwrap();
    let contents = fs::read_to_string("curl/libcurl.pc.in").unwrap();
    fs::write(
        pkgconfig.join("libcurl.pc"),
        contents
            .replace("@prefix@", dst.to_str().unwrap())
            .replace("@exec_prefix@", "")
            .replace("@libdir@", dst.join("lib").to_str().unwrap())
            .replace("@includedir@", include.to_str().unwrap())
            .replace("@CPPFLAG_CURL_STATICLIB@", "-DCURL_STATICLIB")
            .replace("@LIBCURL_LIBS@", "")
            .replace("@SUPPORT_FEATURES@", "")
            .replace("@SUPPORT_PROTOCOLS@", "")
            .replace("@CURLVERSION@", "8.23.0"),
    )
    .unwrap();

    let mut cfg = cc::Build::new();
    cfg.out_dir(&build)
        .include("curl/lib")
        .include("curl/include")
        .define("BUILDING_LIBCURL", None)
        .define("CURL_DISABLE_DICT", None)
        .define("CURL_DISABLE_GOPHER", None)
        .define("CURL_DISABLE_IMAP", None)
        .define("CURL_DISABLE_LDAP", None)
        .define("CURL_DISABLE_LDAPS", None)
        .define("CURL_DISABLE_POP3", None)
        .define("CURL_DISABLE_RTSP", None)
        .define("CURL_DISABLE_SMB", None)
        .define("CURL_DISABLE_SMTP", None)
        .define("CURL_DISABLE_TELNET", None)
        .define("CURL_DISABLE_TFTP", None)
        .define("CURL_STATICLIB", None)
        .define("USE_IPV6", None)
        .define("HAVE_SOCKADDR_IN6_SIN6_SCOPE_ID", None)
        .define("HAVE_ASSERT_H", None)
        .define("CURL_OS", "\"unknown\"") // TODO
        .define("HAVE_ZLIB_H", None)
        .define("HAVE_LONGLONG", None)
        .define("HAVE_LIBZ", None)
        .define("HAVE_BOOL_T", None)
        .define("HAVE_STDBOOL_H", None)
        .define("HAVE_STDINT_H", None)
        .define("USE_RESOLV_THREADED", None)
        .file("curl/lib/altsvc.c")
        .file("curl/lib/api.c")
        .file("curl/lib/bufq.c")
        .file("curl/lib/bufref.c")
        .file("curl/lib/cf-h1-proxy.c")
        .file("curl/lib/cf-haproxy.c")
        .file("curl/lib/cf-https-connect.c")
        .file("curl/lib/cf-ip-happy.c")
        .file("curl/lib/cf-recvbuf.c")
        .file("curl/lib/cf-setup.c")
        .file("curl/lib/cf-socket.c")
        .file("curl/lib/cfilters.c")
        .file("curl/lib/conncache.c")
        .file("curl/lib/connect.c")
        .file("curl/lib/content_encoding.c")
        .file("curl/lib/cookie.c")
        .file("curl/lib/creds.c")
        .file("curl/lib/cshutdn.c")
        .file("curl/lib/curl_addrinfo.c")
        .file("curl/lib/curl_ed25519.c")
        .file("curl/lib/curl_fopen.c")
        .file("curl/lib/curl_get_line.c")
        .file("curl/lib/curl_memrchr.c")
        .file("curl/lib/curl_range.c")
        .file("curl/lib/curl_sha512_256.c")
        .file("curl/lib/curl_share.c")
        .file("curl/lib/curl_threads.c")
        .file("curl/lib/curl_trc.c")
        .file("curl/lib/curlx/base64.c")
        .file("curl/lib/curlx/basename.c")
        .file("curl/lib/curlx/dynbuf.c")
        .file("curl/lib/curlx/win32-fopen.c")
        .file("curl/lib/curlx/inet_ntop.c")
        .file("curl/lib/curlx/inet_pton.c")
        .file("curl/lib/curlx/nonblock.c")
        .file("curl/lib/curlx/snprintf.c")
        .file("curl/lib/curlx/strcopy.c")
        .file("curl/lib/curlx/strdup.c")
        .file("curl/lib/curlx/strerr.c")
        .file("curl/lib/curlx/strparse.c")
        .file("curl/lib/curlx/timediff.c")
        .file("curl/lib/curlx/timeval.c")
        .file("curl/lib/curlx/wait.c")
        .file("curl/lib/curlx/warnless.c")
        .file("curl/lib/cw-out.c")
        .file("curl/lib/cw-pause.c")
        .file("curl/lib/dict.c")
        .file("curl/lib/dynhds.c")
        .file("curl/lib/easy.c")
        .file("curl/lib/escape.c")
        .file("curl/lib/file.c")
        .file("curl/lib/fileinfo.c")
        .file("curl/lib/formdata.c")
        .file("curl/lib/ftp.c")
        .file("curl/lib/getenv.c")
        .file("curl/lib/getinfo.c")
        .file("curl/lib/gopher.c")
        .file("curl/lib/hash.c")
        .file("curl/lib/headers.c")
        .file("curl/lib/hmac.c")
        .file("curl/lib/hsts.c")
        .file(http_source(&dst))
        .file("curl/lib/http1.c")
        .file("curl/lib/http_aws_sigv4.c")
        .file("curl/lib/http_chunks.c")
        .file("curl/lib/http_digest.c")
        .file("curl/lib/http_httpsig.c")
        .file("curl/lib/http_proxy.c")
        .file("curl/lib/idn.c")
        .file("curl/lib/if2ip.c")
        .file("curl/lib/imap.c")
        .file("curl/lib/ldap.c")
        .file("curl/lib/llist.c")
        .file("curl/lib/macos.c")
        .file("curl/lib/md5.c")
        .file("curl/lib/mime.c")
        .file("curl/lib/mprintf.c")
        .file("curl/lib/mqtt.c")
        .file("curl/lib/multi.c")
        .file("curl/lib/multi_ev.c")
        .file("curl/lib/multi_ntfy.c")
        .file("curl/lib/netrc.c")
        .file("curl/lib/parsedate.c")
        .file("curl/lib/peer.c")
        .file("curl/lib/pop3.c")
        .file("curl/lib/progress.c")
        .file("curl/lib/protocol.c")
        .file("curl/lib/proxy.c")
        .file("curl/lib/ptrarray.c")
        .file("curl/lib/rand.c")
        .file("curl/lib/ratelimit.c")
        .file("curl/lib/request.c")
        .file("curl/lib/rtsp.c")
        .file("curl/lib/select.c")
        .file("curl/lib/sendf.c")
        .file("curl/lib/setopt.c")
        .file("curl/lib/sha256.c")
        .file("curl/lib/slist.c")
        .file("curl/lib/smtp.c")
        .file("curl/lib/socketpair.c")
        .file("curl/lib/socks.c")
        .file("curl/lib/splay.c")
        .file("curl/lib/strcase.c")
        .file("curl/lib/strequal.c")
        .file("curl/lib/strerror.c")
        .file("curl/lib/telnet.c")
        .file("curl/lib/tftp.c")
        .file("curl/lib/thrdpool.c")
        .file("curl/lib/thrdqueue.c")
        .file("curl/lib/transfer.c")
        .file("curl/lib/u8_strset.c")
        .file("curl/lib/u32_ptrset.c")
        .file("curl/lib/uint-bset.c")
        .file("curl/lib/uint-spbset.c")
        .file("curl/lib/uint-table.c")
        .file(url_source(&dst))
        .file("curl/lib/urlapi.c")
        .file("curl/lib/vauth/digest.c")
        .file("curl/lib/vauth/vauth.c")
        .file("curl/lib/vdns/asyn-base.c")
        .file("curl/lib/vdns/asyn-thrdd.c")
        .file("curl/lib/vdns/cf-dns.c")
        .file("curl/lib/vdns/dnscache.c")
        .file("curl/lib/vdns/doh.c")
        .file("curl/lib/vdns/hostip.c")
        .file("curl/lib/vdns/hostip6.c")
        .file("curl/lib/version.c")
        .file("curl/lib/vquic/vquic-tls.c")
        .file("curl/lib/vquic/vquic.c")
        .file("curl/lib/vssh/vssh.c")
        .file("curl/lib/vtls/hostcheck.c")
        .file("curl/lib/vtls/keylog.c")
        .file("curl/lib/vtls/vtls.c")
        .file("curl/lib/vtls/vtls_config.c")
        .file("curl/lib/vtls/vtls_scache.c")
        .file(websocket_source(&dst))
        .define("HAVE_GETADDRINFO", None)
        .define("HAVE_GETPEERNAME", None)
        .define("HAVE_GETSOCKNAME", None)
        .warnings(false);

    if cfg!(feature = "ntlm") {
        cfg.file("curl/lib/curl_endian.c")
            .file("curl/lib/curl_gethostname.c")
            .file("curl/lib/curl_ntlm_core.c")
            .file("curl/lib/http_ntlm.c")
            .file("curl/lib/md4.c")
            .file("curl/lib/vauth/ntlm.c")
            .file("curl/lib/vauth/ntlm_sspi.c");
    } else {
        cfg.define("CURL_DISABLE_NTLM", None);
    }

    if cfg!(feature = "protocol-ftp") {
        cfg.file("curl/lib/curl_fnmatch.c")
            .file("curl/lib/ftp.c")
            .file("curl/lib/ftplistparser.c")
            .file("curl/lib/pingpong.c");
    } else {
        cfg.define("CURL_DISABLE_FTP", None);
    }

    if cfg!(feature = "http2") {
        cfg.define("USE_NGHTTP2", None)
            .define("NGHTTP2_STATICLIB", None)
            .file("curl/lib/cf-h2-proxy.c")
            .file(http2_source(&dst));

        println!("cargo:rustc-cfg=link_libnghttp2");
        if let Some(path) = env::var_os("DEP_NGHTTP2_ROOT") {
            let path = PathBuf::from(path);
            cfg.include(path.join("include"));
        }
    }

    if cfg!(feature = "brotli") {
        cfg.define("HAVE_BROTLI", None)
            .include(find_brotli_include());
        println!("cargo:rustc-cfg=link_brotli");
    }

    println!("cargo:rustc-cfg=link_libz");
    if let Some(path) = env::var_os("DEP_Z_INCLUDE") {
        cfg.include(path);
    }

    if cfg!(feature = "spnego") {
        cfg.define("USE_SPNEGO", None)
            .file("curl/lib/http_negotiate.c")
            .file("curl/lib/vauth/vauth.c");
    }

    // Configure TLS backend. Since Cargo does not support mutually exclusive
    // features, make sure we only compile one vtls.
    if cfg!(feature = "rustls") {
        cfg.define("USE_RUSTLS", None)
            .file("curl/lib/vtls/cipher_suite.c")
            .file("curl/lib/vtls/rustls.c")
            .file("curl/lib/vtls/x509asn1.c")
            .include(env::var_os("DEP_RUSTLS_FFI_INCLUDE").unwrap());
    } else if cfg!(feature = "windows-static-ssl") {
        if windows {
            cfg.define("USE_OPENSSL", None)
                .file("curl/lib/vtls/openssl.c");
            // We need both openssl and zlib
            // Those can be installed with
            // ```shell
            // git clone https://github.com/microsoft/vcpkg
            // cd vcpkg
            // ./bootstrap-vcpkg.bat -disableMetrics
            // ./vcpkg.exe integrate install
            // ./vcpkg.exe install openssl:x64-windows-static-md
            // ```
            #[cfg(target_env = "msvc")]
            vcpkg::Config::new().find_package("openssl").ok();
            #[cfg(target_env = "msvc")]
            vcpkg::Config::new().find_package("zlib").ok();
        } else {
            panic!("Not available on non windows platform")
        }
    } else if cfg!(feature = "ssl") {
        if windows {
            // For windows, spnego feature is auto on in case ssl feature is on.
            // Please see definition of USE_SPNEGO in curl_setup.h for more info.
            cfg.define("USE_WINDOWS_SSPI", None)
                .define("USE_SCHANNEL", None)
                .file("curl/lib/http_negotiate.c")
                .file("curl/lib/curl_sspi.c")
                .file("curl/lib/socks_sspi.c")
                .file("curl/lib/vauth/krb5_sspi.c")
                .file("curl/lib/vauth/spnego_sspi.c")
                .file("curl/lib/vauth/vauth.c")
                .file("curl/lib/vtls/schannel.c")
                .file("curl/lib/vtls/schannel_verify.c")
                .file("curl/lib/vtls/x509asn1.c");
        } else {
            cfg.define("USE_OPENSSL", None).file(openssl_source(&dst));

            // libcurl builds ECH with HTTPS RR support even when callers
            // supply their own ECHConfigList via CURLOPT_ECH.
            if cfg!(feature = "aws-lc-ech") {
                cfg.define("USE_HTTPSRR", None)
                    .define("USE_ECH", None)
                    .define("HAVE_SSL_SET1_ECH_CONFIG_LIST", None)
                    .file("curl/lib/vdns/httpsrr.c");
            }

            if target.contains("-apple-") && cfg!(feature = "apple-sectrust") {
                cfg.define("USE_APPLE_SECTRUST", None)
                    .file("curl/lib/vtls/apple.c");
            }

            println!("cargo:rustc-cfg=link_openssl");
            if let Some(path) = env::var_os("DEP_OPENSSL_INCLUDE") {
                cfg.include(path);
            }
        }
    }

    // Configure platform-specific details.
    if windows {
        if windows_unicode {
            cfg.define("UNICODE", None).define("_UNICODE", None);
        }

        cfg.define("HAVE_CONFIG_H", None)
            .include(&dst)
            .define("WIN32", None)
            .define("USE_THREADS_WIN32", None)
            .define("HAVE_IOCTLSOCKET_FIONBIO", None)
            .define("USE_WINSOCK", None)
            .file("curl/lib/bufref.c")
            .file("curl/lib/vauth/digest_sspi.c")
            .file("curl/lib/curlx/multibyte.c")
            .file("curl/lib/curlx/version_win32.c")
            .file("curl/lib/curlx/winapi.c");

        if cfg!(feature = "spnego") {
            cfg.file("curl/lib/vauth/spnego_sspi.c");
        }
    } else {
        cfg.define("RECV_TYPE_ARG1", "int")
            .define("HAVE_PTHREAD_H", None)
            .define("HAVE_ARPA_INET_H", None)
            .define("HAVE_ERRNO_H", None)
            .define("HAVE_FCNTL_H", None)
            .define("HAVE_NETDB_H", None)
            .define("HAVE_NETINET_IN_H", None)
            .define("HAVE_NETINET_TCP_H", None)
            .define("HAVE_POLL_H", None)
            .define("HAVE_FCNTL_O_NONBLOCK", None)
            .define("HAVE_SYS_SELECT_H", None)
            .define("HAVE_SYS_STAT_H", None)
            .define("HAVE_SYS_TIME_H", None)
            .define("HAVE_UNISTD_H", None)
            .define("HAVE_RECV", None)
            .define("HAVE_SELECT", None)
            .define("HAVE_SEND", None)
            .define("HAVE_SOCKET", None)
            .define("HAVE_STERRROR_R", None)
            .define("HAVE_SOCKETPAIR", None)
            .define("HAVE_STRUCT_TIMEVAL", None)
            .define("HAVE_SYS_UN_H", None)
            .define("HAVE_THREADS_POSIX", None)
            .define("USE_UNIX_SOCKETS", None)
            .define("RECV_TYPE_ARG2", "void*")
            .define("RECV_TYPE_ARG3", "size_t")
            .define("RECV_TYPE_ARG4", "int")
            .define("RECV_TYPE_RETV", "ssize_t")
            .define("SEND_QUAL_ARG2", "const")
            .define("SEND_TYPE_ARG1", "int")
            .define("SEND_TYPE_ARG2", "void*")
            .define("SEND_TYPE_ARG3", "size_t")
            .define("SEND_TYPE_ARG4", "int")
            .define("SEND_TYPE_RETV", "ssize_t")
            .define("SIZEOF_CURL_OFF_T", "8")
            .define("SIZEOF_INT", "4")
            .define("SIZEOF_SHORT", "2");

        if target.contains("-apple-") {
            cfg.define("__APPLE__", None)
                .define("HAVE_MACH_ABSOLUTE_TIME", None)
                // Rust's `std` provides the necessary symbols since:
                // https://github.com/rust-lang/rust/pull/138944
                .define("HAVE_BUILTIN_AVAILABLE", None);
        } else {
            cfg.define("HAVE_CLOCK_GETTIME_MONOTONIC", None)
                .define("HAVE_GETTIMEOFDAY", None)
                // poll() on various versions of macOS are janky, so only use it
                // on non-macOS unix-likes. This matches the official default
                // build configuration as well.
                .define("HAVE_POLL_FINE", None);
        }

        if cfg!(feature = "spnego") {
            cfg.define("HAVE_GSSAPI", None)
                .file("curl/lib/curl_gssapi.c")
                .file("curl/lib/socks_gssapi.c")
                .file("curl/lib/vauth/spnego_gssapi.c");
            if let Some(path) = env::var_os("GSSAPI_ROOT") {
                let path = PathBuf::from(path);
                cfg.include(path.join("include"));
            }

            // Link against the MIT gssapi library. It might be desirable to add support for
            // choosing between MIT and Heimdal libraries in the future.
            println!("cargo:rustc-link-lib=gssapi_krb5");
        }

        let width = env::var("CARGO_CFG_TARGET_POINTER_WIDTH")
            .unwrap()
            .parse::<usize>()
            .unwrap();
        cfg.define("SIZEOF_SSIZE_T", Some(&(width / 8).to_string()[..]));
        cfg.define("SIZEOF_SIZE_T", Some(&(width / 8).to_string()[..]));
        cfg.define("SIZEOF_LONG", Some(&(width / 8).to_string()[..]));

        cfg.flag("-fvisibility=hidden");
    }

    cfg.compile("curl");

    if windows {
        println!("cargo:rustc-link-lib=ws2_32");
        println!("cargo:rustc-link-lib=crypt32");
        println!("cargo:rustc-link-lib=iphlpapi");
        println!("cargo:rustc-link-lib=advapi32");
        println!("cargo:rustc-link-lib=secur32");
        println!("cargo:rustc-link-lib=bcrypt");
    }

    // Illumos/Solaris requires explicit linking with libnsl
    if target.contains("solaris") {
        println!("cargo:rustc-link-lib=nsl");
    }

    if target.contains("-apple-") {
        println!("cargo:rustc-link-lib=framework=Security");
        println!("cargo:rustc-link-lib=framework=CoreFoundation");
        println!("cargo:rustc-link-lib=framework=CoreServices");
        println!("cargo:rustc-link-lib=framework=SystemConfiguration");
    }
}

#[cfg(not(target_env = "msvc"))]
fn try_vcpkg() -> bool {
    false
}

#[cfg(target_env = "msvc")]
fn try_vcpkg() -> bool {
    // the import library for the dll is called libcurl_imp
    let mut successful_probe_details = match vcpkg::Config::new()
        .lib_names("libcurl_imp", "libcurl")
        .emit_includes(true)
        .probe("curl")
    {
        Ok(details) => Some(details),
        Err(e) => {
            println!("first run of vcpkg did not find libcurl: {}", e);
            None
        }
    };

    if successful_probe_details.is_none() {
        match vcpkg::Config::new()
            .lib_name("libcurl")
            .emit_includes(true)
            .probe("curl")
        {
            Ok(details) => successful_probe_details = Some(details),
            Err(e) => println!("second run of vcpkg did not find libcurl: {}", e),
        }
    }

    if successful_probe_details.is_some() {
        // Found libcurl which depends on openssl, libssh2 and zlib
        // in the a default vcpkg installation. Probe for them
        // but do not fail if they are not present as we may be working
        // with a customized vcpkg installation.
        vcpkg::Config::new()
            .lib_name("libeay32")
            .lib_name("ssleay32")
            .probe("openssl")
            .ok();

        vcpkg::probe_package("libssh2").ok();

        vcpkg::Config::new()
            .lib_names("zlib", "zlib1")
            .probe("zlib")
            .ok();

        println!("cargo:rustc-link-lib=crypt32");
        println!("cargo:rustc-link-lib=gdi32");
        println!("cargo:rustc-link-lib=user32");
        println!("cargo:rustc-link-lib=wldap32");
        return true;
    }
    false
}

fn try_pkg_config() -> bool {
    let mut cfg = pkg_config::Config::new();
    cfg.cargo_metadata(false);
    let lib = match cfg.probe("libcurl") {
        Ok(lib) => lib,
        Err(e) => {
            println!(
                "Couldn't find libcurl from pkgconfig ({:?}), \
                 compiling it from source...",
                e
            );
            return false;
        }
    };

    // Not all system builds of libcurl have http2 features enabled, so if we've
    // got a http2-requested build then we may fall back to a build from source.
    if cfg!(feature = "http2") && !curl_config_reports_http2() {
        return false;
    }

    // Re-find the library to print cargo's metadata, then print some extra
    // metadata as well.
    cfg.cargo_metadata(true).probe("libcurl").unwrap();
    for path in lib.include_paths.iter() {
        println!("cargo:include={}", path.display());
    }
    true
}

fn openssl_source(dst: &Path) -> PathBuf {
    let source = PathBuf::from("curl/lib/vtls/openssl.c");
    if !cfg!(feature = "aws-lc-ech") {
        return source;
    }

    // Keep the AWS-LC hard-mode checks local to this translation unit.
    // Fail on a changed handshake path when updating the bundled libcurl.
    println!("cargo:rerun-if-changed=aws_lc_ech.c");
    let mut contents = fs::read_to_string(source).unwrap().replace("\r\n", "\n");
    for (anchor, insert) in [
        ("static CURLcode ossl_init_ech(", include_str!("aws_lc_ech.c")),
        (
            "      infof(data, \"ECH: requested but no ECHConfig available\");",
            "      if(conn_config->ech == CURLECH_HARD)\n        failf(data, \"ECH: no ECH configuration in the HTTPS record\");",
        ),
        (
            "  if(connssl->alpn && (connssl->state != ssl_connection_deferred)) {",
            "  if(Curl_ssl_cf_get_filter_config(cf)->ech == CURLECH_HARD)\n    require_ech_offer(octx->ssl, cf, data);\n",
        ),
        (
            "    Curl_ossl_report_handshake(data, octx);",
            "    if(Curl_ssl_cf_get_filter_config(cf)->ech == CURLECH_HARD &&\n       !SSL_ech_accepted(octx->ssl)) {\n      failf(data, \"ECH: server did not accept ECH\");\n      return CURLE_SSL_CONNECT_ERROR;\n    }\n",
        ),
    ] {
        assert_eq!(contents.matches(anchor).count(), 1, "recheck AWS-LC ECH guard");
        contents = contents.replacen(anchor, &format!("{insert}\n{anchor}"), 1);
    }
    let path = dst.join("openssl.c");
    fs::write(&path, contents).unwrap();
    path
}

fn websocket_source(dst: &Path) -> PathBuf {
    let source = PathBuf::from("curl/lib/ws.c");
    if !cfg!(feature = "websocket") {
        return source;
    }

    // libcurl accepts an HTTP/1.0 101 response, but its HTTP persistence
    // default then closes the upgraded connection when CONNECT_ONLY finishes.
    // Preserve the accepted WebSocket just as for HTTP/1.1. Generate this one
    // patched translation unit without modifying the pinned upstream submodule
    // or requiring a patch executable on Windows. Recheck on libcurl updates.
    let before = "  k->upgr101 = UPGR101_RECEIVED;\n  k->header = FALSE; /* we will not get more responses */\n";
    let after = "  k->upgr101 = UPGR101_RECEIVED;\n  k->header = FALSE; /* we will not get more responses */\n\n  /* HTTP persistence no longer governs an accepted protocol upgrade. */\n  if(k->httpversion == 10)\n    connkeep(data->conn);\n";
    let mut contents = fs::read_to_string(&source).unwrap().replace("\r\n", "\n");
    assert_eq!(
        contents.matches(before).count(),
        1,
        "recheck the HTTP/1.0 WebSocket upgrade patch against bundled libcurl"
    );
    contents = contents.replacen(before, after, 1);

    // recvbuf has a soft allocation limit. Slurping until the socket blocks
    // can prefetch an entire stream before returning one payload chunk and
    // prevent the caller from applying receive backpressure. Read one bounded
    // buffer chunk instead, then let the WebSocket decoder return to the caller.
    // Newer libcurl queues automatic PONGs. Flush them before another read:
    // a peer may wait for the PONG before sending any application payload.
    let before = "        result = Curl_bufq_slurp(&ws->recvbuf, nw_in_recv, data, &n);";
    let after = r#"        if(!data->set.ws_raw_mode && !ws->using_reader && ws->pending.type) {
          result = ws_flush(data, ws, Curl_api_is_in_callback(data));
          if(result && result != CURLE_AGAIN)
            goto out;
        }
        result = Curl_bufq_sipn(&ws->recvbuf, 0, nw_in_recv, data, &n);"#;
    assert_eq!(
        contents.matches(before).count(),
        1,
        "recheck the WebSocket receive prefetch patch against bundled libcurl"
    );
    let patched = dst.join("ws.c");
    fs::write(&patched, contents.replacen(before, after, 1)).unwrap();
    patched
}

fn http_source(dst: &Path) -> PathBuf {
    let source = PathBuf::from("curl/lib/http.c");
    let mut contents = fs::read_to_string(source).unwrap().replace("\r\n", "\n");
    http_net_profile_patch(&mut contents);
    if !cfg!(feature = "browser-response-headers") {
        let patched = dst.join("http.c");
        fs::write(&patched, contents).unwrap();
        return patched;
    }

    // Keep the upstream submodule untouched, as for websocket_source. Only
    // HTTP/1 response parsing uses the browser's CR-delimited field segments;
    // HTTP/2 and HTTP/3 still use libcurl's strict header validation.
    println!("cargo:rerun-if-changed=http_browser_headers.c");
    let anchor = "static CURLcode http_parse_headers(struct Curl_easy *data,";
    assert_eq!(contents.matches(anchor).count(), 1);
    contents = contents.replacen(
        anchor,
        &format!("{}\n{anchor}", include_str!("http_browser_headers.c")),
        1,
    );
    for before in [
        "result = http_rw_hd(data, curlx_dyn_ptr(&data->state.headerb),",
        "result = http_rw_hd(data, hd, hlen, buf, blen, &consumed);",
    ] {
        assert_eq!(
            contents.matches(before).count(),
            1,
            "recheck browser HTTP/1 response parsing against bundled libcurl"
        );
        contents = contents.replacen(
            before,
            &before.replace("http_rw_hd(", "http_rw_hd_browser("),
            1,
        );
    }
    let before = "  return checkhttpprefix(data, s, len);\n}";
    assert_eq!(contents.matches(before).count(), 1);
    contents = contents.replacen(
        before,
        r#"  if(conn->scheme->protocol & PROTO_FAMILY_HTTP) {
    size_t slop = 0;
    /* Chromium locates the status line within four leading bytes. */
    while(len && *s == '\r' && slop < 4) {
      s++;
      len--;
      slop++;
    }
  }
  return checkhttpprefix(data, s, len);
}"#,
        1,
    );
    let before = "  result = Curl_http_write_resp_hds(data, buf, blen, &consumed);\n";
    assert_eq!(contents.matches(before).count(), 1);
    contents = contents.replacen(
        before,
        &format!(
            "{before}{}",
            r#"  if(!result && is_eos && data->req.header &&
     (data->conn->scheme->protocol & PROTO_FAMILY_HTTP) &&
     data->req.httpversion < 20 && data->req.httpcode >= 200) {
    result = http_finish_browser_headers(data);
    goto out;
  }
"#
        ),
        1,
    );
    let patched = dst.join("http.c");
    fs::write(&patched, contents).unwrap();
    patched
}

/// Asserts `before` occurs exactly once in `contents`, then replaces it.
fn patch_once(contents: &mut String, purpose: &str, before: &str, after: &str) {
    assert_eq!(
        contents.matches(before).count(),
        1,
        "recheck the Moli network profile patch ({purpose}) against bundled libcurl"
    );
    *contents = contents.replacen(before, after, 1);
}

/// Moli: opt-in Chrome profile, HTTP/1 request side. The profile is a
/// per-handle choice (moli_net_profile.c); default handles are unchanged.
fn http_net_profile_patch(contents: &mut String) {
    println!("cargo:rerun-if-changed=moli_net_profile.c");
    let anchor = "CURLcode Curl_add_custom_headers(struct Curl_easy *data,\n";
    patch_once(
        contents,
        "profile marker",
        anchor,
        &format!("{}\n{anchor}", include_str!("moli_net_profile.c")),
    );
    // Chrome sends `priority` (RFC 9218) only over HTTP/2 and HTTP/3. Moli
    // picks header values before ALPN, so drop it here for HTTP/1.x.
    patch_once(
        contents,
        "priority on HTTP/1",
        "      else if(curlx_str_casecompare(&name, \"Connection\"))",
        "      else if((httpversion < 20) && Curl_moli_chrome_profile(data) &&\n              curlx_str_casecompare(&name, \"priority\"))\n        /* Moli: Chrome sends priority only over HTTP/2 */\n        ;\n      else if(curlx_str_casecompare(&name, \"Connection\"))",
    );
    // Chrome's HTTP/1 layout starts Host, Connection, Content-Length; the
    // custom (browser) headers keep their own order after that. Connection
    // then runs before UPGRADE/TE could add values, so the Chrome profile
    // always supplies its own Connection header (keep-alive, or Upgrade).
    patch_once(
        contents,
        "HTTP/1 header order",
        "  for(hd_id = 0; hd_id <= H1_HD_LAST; ++hd_id) {\n    result = http_add_hd(data, &req, (http_hd_t)hd_id,\n",
        r#"  for(hd_id = 0; hd_id <= H1_HD_LAST; ++hd_id) {
    /* Moli: Chrome profile order. TRANSFER_ENCODING stays before CONTENT,
       which reads the upload_chunky it sets. */
    static const http_hd_t moli_chrome_order[] = {
      H1_HD_REQUEST, H1_HD_HOST, H1_HD_CONNECTION, H1_HD_TRANSFER_ENCODING,
      H1_HD_CONTENT,
#ifndef CURL_DISABLE_PROXY
      H1_HD_PROXY_AUTH,
#endif
      H1_HD_AUTH, H1_HD_RANGE, H1_HD_USER_AGENT, H1_HD_ACCEPT, H1_HD_TE,
      H1_HD_ACCEPT_ENCODING, H1_HD_REFERER,
#ifndef CURL_DISABLE_PROXY
      H1_HD_PROXY_CONNECTION,
#endif
#ifndef CURL_DISABLE_ALTSVC
      H1_HD_ALT_USED,
#endif
      H1_HD_UPGRADE, H1_HD_COOKIES, H1_HD_CONDITIONALS, H1_HD_CUSTOM,
      H1_HD_LAST
    };
    DEBUGASSERT(CURL_ARRAYSIZE(moli_chrome_order) == H1_HD_LAST + 1);
    result = http_add_hd(data, &req, Curl_moli_chrome_profile(data) ?
                         moli_chrome_order[hd_id] : (http_hd_t)hd_id,
"#,
    );
}

/// Moli: under the Chrome profile, wss:// offers ALPN `http/1.1` as Chrome
/// does (libcurl's wss scheme has no PROTOPT_ALPN, so it offers none).
fn url_source(dst: &Path) -> PathBuf {
    let mut contents = fs::read_to_string("curl/lib/url.c")
        .unwrap()
        .replace("\r\n", "\n");
    patch_once(
        &mut contents,
        "wss ALPN",
        "  if(needle->scheme->flags & PROTOPT_ALPN) {",
        "  if((needle->scheme->flags & PROTOPT_ALPN) ||\n     (Curl_moli_chrome_profile(data) &&\n      (needle->scheme->protocol & CURLPROTO_WSS))) {",
    );
    let anchor = "static CURLcode url_create_needle(struct Curl_easy *data,";
    patch_once(
        &mut contents,
        "profile declaration",
        anchor,
        &format!("int Curl_moli_chrome_profile(const struct Curl_easy *data);\n\n{anchor}"),
    );
    let patched = dst.join("url.c");
    fs::write(&patched, contents).unwrap();
    patched
}

fn curl_config_reports_http2() -> bool {
    let output = Command::new("curl-config").arg("--features").output();
    let output = match output {
        Ok(out) => out,
        Err(e) => {
            println!("failed to run curl-config ({}), building from source", e);
            return false;
        }
    };
    if !output.status.success() {
        println!("curl-config failed: {}", output.status);
        return false;
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    if !stdout.contains("HTTP2") {
        println!(
            "failed to find http-2 feature enabled in pkg-config-found \
             libcurl, building from source"
        );
        return false;
    }

    true
}

fn find_brotli_include() -> PathBuf {
    let manifest_dir = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let workspace_root = manifest_dir.parent().unwrap().to_path_buf();

    let mut roots = vec![workspace_root.join("vendor"), manifest_dir.join("vendor")];

    if let Some(cargo_home) = cargo_home() {
        roots.push(cargo_home.join("registry").join("src"));
        roots.push(cargo_home.join("git").join("checkouts"));
    }

    for root in roots {
        if let Some(path) = brotli_include_in(&root) {
            return path;
        }
    }

    panic!(
        "failed to locate brotlic-sys headers; searched workspace vendor/ and cargo registry sources"
    );
}

fn cargo_home() -> Option<PathBuf> {
    env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".cargo")))
}

fn brotli_include_in(root: &Path) -> Option<PathBuf> {
    fn candidate(dir: &Path) -> Option<PathBuf> {
        let include = dir.join("brotli").join("c").join("include");
        if dir
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with("brotlic-sys-"))
            && include.join("brotli").join("decode.h").exists()
        {
            Some(include)
        } else {
            None
        }
    }

    let entries = fs::read_dir(root).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }

        if let Some(include) = candidate(&path) {
            return Some(include);
        }

        let children = match fs::read_dir(&path) {
            Ok(children) => children,
            Err(_) => continue,
        };
        for child in children.flatten() {
            let child_path = child.path();
            if !child_path.is_dir() {
                continue;
            }

            if let Some(include) = candidate(&child_path) {
                return Some(include);
            }
        }
    }

    None
}

/// Moli: copy lib/http2.c with the opt-in Chrome HTTP/2 profile. A connection
/// takes the profile of the handle that opens it (`ctx->moli_chrome`, from
/// `Curl_moli_chrome_profile`); Chrome handles also set their own cipher list,
/// so libcurl never shares a connection between profiles. Default handles keep
/// upstream behaviour. Like http_source, each replacement asserts its anchor
/// exists exactly once; recheck them on every libcurl update.
fn http2_source(dst: &Path) -> PathBuf {
    println!("cargo:rerun-if-changed=moli_http2_profile.c");
    let mut contents = fs::read_to_string("curl/lib/http2.c")
        .unwrap()
        .replace("\r\n", "\n");
    let mut patch = |purpose: &str, before: &str, after: &str| {
        patch_once(&mut contents, &format!("HTTP/2 {purpose}"), before, after);
    };

    // Chrome sends four SETTINGS entries; libcurl's array holds three.
    patch(
        "settings capacity",
        "#define H2_SETTINGS_IV_LEN 3\n",
        "#define H2_SETTINGS_IV_LEN 4\n",
    );
    // Connection state: the profile bit, partial frame writes (so the HEADERS
    // rewrite only ever sees a send_callback chunk that starts a frame), and
    // the open streams Chrome's dependency chain is built from.
    patch(
        "connection state",
        "  BIT(nw_out_blocked);\n};",
        "  BIT(nw_out_blocked);\n  BIT(moli_chrome); /* Moli: Chrome profile connection */\n  BIT(moli_send_partial); /* Moli: last send wrote part of a frame */\n  size_t moli_nopen; /* Moli: open streams in moli_open */\n  struct { int32_t sid; uint8_t urgency; } moli_open[256];\n};",
    );
    let anchor = "static uint32_t cf_h2_initial_win_size(struct Curl_easy *data)\n";
    patch(
        "profile helpers",
        anchor,
        &format!("{}\n{anchor}", include_str!("moli_http2_profile.c")),
    );
    // Per-stream initial window: SETTINGS_INITIAL_WINDOW_SIZE 6291456.
    patch(
        "initial stream window",
        "    return CURLMAX((uint32_t)rps, 8192);\n#endif\n  return H2_STREAM_WINDOW_SIZE_INITIAL;\n}",
        "    return CURLMAX((uint32_t)rps, 8192);\n#endif\n  return Curl_moli_chrome_profile(data) ?\n    MOLI_CHROME_STREAM_WINDOW : H2_STREAM_WINDOW_SIZE_INITIAL;\n}",
    );
    // Keep the stream window at Chrome's 6 MiB instead of growing to 10 MiB.
    patch(
        "desired stream window",
        "  return H2_STREAM_WINDOW_SIZE_MAX;\n}",
        "  return ((struct cf_h2_ctx *)cf->ctx)->moli_chrome ?\n    MOLI_CHROME_STREAM_WINDOW : H2_STREAM_WINDOW_SIZE_MAX;\n}",
    );
    // SETTINGS ids, values and order.
    patch(
        "settings",
        "                                struct cf_h2_ctx *ctx)\n{\n  iv[0].settings_id = NGHTTP2_SETTINGS_MAX_CONCURRENT_STREAMS;",
        "                                struct cf_h2_ctx *ctx)\n{\n  if(Curl_moli_chrome_profile(data)) {\n    size_t ivlen = moli_chrome_settings(iv, data, cf_h2_initial_win_size(data));\n    if(ctx)\n      ctx->initial_win_size = iv[2].value;\n    return ivlen;\n  }\n  iv[0].settings_id = NGHTTP2_SETTINGS_MAX_CONCURRENT_STREAMS;",
    );
    // The opening handle decides the connection's profile.
    patch(
        "connection profile",
        "  DEBUGASSERT(!ctx->h2);\n  DEBUGASSERT(ctx->initialized);\n",
        "  DEBUGASSERT(!ctx->h2);\n  DEBUGASSERT(ctx->initialized);\n  ctx->moli_chrome = Curl_moli_chrome_profile(data);\n",
    );
    // Connection WINDOW_UPDATE increment 15663105.
    patch(
        "connection window",
        "  rc = nghttp2_session_set_local_window_size(ctx->h2, NGHTTP2_FLAG_NONE, 0,\n                                             HTTP2_HUGE_WINDOW_SIZE);",
        "  rc = nghttp2_session_set_local_window_size(ctx->h2, NGHTTP2_FLAG_NONE, 0,\n                                             ctx->moli_chrome ?\n                                             MOLI_CHROME_CONN_WINDOW :\n                                             HTTP2_HUGE_WINDOW_SIZE);",
    );
    // Per-stream urgency, from the `priority` field (weight and parent).
    patch(
        "stream urgency",
        "  curl_off_t nrcvd_data;  /* number of DATA bytes received */\n",
        "  curl_off_t nrcvd_data;  /* number of DATA bytes received */\n  uint8_t moli_urgency; /* Moli: RFC 9218 urgency + 1, 0 = unset */\n",
    );
    // Pseudo-header order m,a,s,p, and the stream urgency.
    patch(
        "pseudo-header order",
        "  nva = Curl_dynhds_to_nva(&h2_headers, &nheader);\n  if(!nva) {\n    result = CURLE_OUT_OF_MEMORY;\n    goto out;\n  }\n\n  h2_pri_spec(data, &pri_spec);",
        "  nva = Curl_dynhds_to_nva(&h2_headers, &nheader);\n  if(!nva) {\n    result = CURLE_OUT_OF_MEMORY;\n    goto out;\n  }\n  if(ctx->moli_chrome) {\n    moli_chrome_pseudo_order(nva, nheader);\n    stream->moli_urgency = (uint8_t)(moli_chrome_urgency(nva, nheader) + 1);\n  }\n\n  h2_pri_spec(data, &pri_spec);",
    );
    // A closed stream can no longer be a dependency parent.
    patch(
        "stream close",
        "  DEBUGASSERT(call_data);\n  /* stream id 0 is the connection, do not look there for streams. */",
        "  DEBUGASSERT(call_data);\n  if(ctx->moli_chrome)\n    moli_chrome_stream_closed(ctx, stream_id);\n  /* stream id 0 is the connection, do not look there for streams. */",
    );
    // HEADERS PRIORITY flag (exclusive, Chrome's parent, stream weight).
    patch(
        "headers priority",
        "  (void)h2;\n  (void)flags;\n  DEBUGASSERT(data);\n\n  if(!cf->connected)",
        r#"  (void)h2;
  (void)flags;
  DEBUGASSERT(data);

  if(ctx->moli_chrome && !ctx->moli_send_partial) {
    int queued = moli_chrome_queue_priority_headers(ctx, buf, blen);
    if(queued < 0) {
      failf(data, "Failed queueing HTTP2 HEADERS");
      return NGHTTP2_ERR_CALLBACK_FAILURE;
    }
    if(queued) {
      if(cf->connected) {
        result = Curl_cf_send_bufq(cf->next, data, &ctx->outbufq, NULL, 0,
                                   &nwritten);
        if(result && result != CURLE_AGAIN) {
          failf(data, "Failed sending HTTP2 data");
          return NGHTTP2_ERR_CALLBACK_FAILURE;
        }
      }
      return (ssize_t)blen;
    }
  }

  if(!cf->connected)"#,
    );
    patch(
        "partial send tracking",
        "  return (nwritten > SSIZE_MAX) ?\n    NGHTTP2_ERR_CALLBACK_FAILURE : (ssize_t)nwritten;\n}",
        "  ctx->moli_send_partial = (nwritten < blen);\n  return (nwritten > SSIZE_MAX) ?\n    NGHTTP2_ERR_CALLBACK_FAILURE : (ssize_t)nwritten;\n}",
    );

    let patched = dst.join("http2.c");
    fs::write(&patched, contents).unwrap();
    patched
}
