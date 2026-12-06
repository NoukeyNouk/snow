mod common;
use common::{HY2, VLESS};
use snow_client::{
    error::Error,
    import::{MAX_URI_BYTES, parse_uri},
    model::{Connection, Security, Transport},
};

#[test]
fn hysteria_userpass_and_default_port_are_preserved() {
    let p = parse_uri("hy2://alice:p%40ss%3Aword%2Bplus@example.invalid?sni=example.invalid#%D0%A2%D0%B5%D1%81%D1%82").unwrap();
    assert_eq!(p.name, "Тест");
    match p.connection {
        Connection::Hysteria2 { password, port, .. } => {
            assert_eq!(port, 443);
            assert_eq!(password.expose(), "alice:p@ss:word+plus");
        }
        _ => panic!("wrong protocol"),
    }
}

#[test]
fn ipv6_and_salamander_are_typed() {
    let p = parse_uri(
        "hysteria2://pw@[2001:db8::1]:8443?obfs=salamander&obfs-password=obfs%2Btest#IPv6",
    )
    .unwrap();
    match p.connection {
        Connection::Hysteria2 {
            server,
            port,
            salamander,
            ..
        } => {
            assert_eq!(server, "2001:db8::1");
            assert_eq!(port, 8443);
            assert_eq!(salamander.unwrap().expose(), "obfs+test");
        }
        _ => panic!("wrong protocol"),
    }
}

#[test]
fn vless_tls_tcp_and_ws() {
    assert!(matches!(
        parse_uri(VLESS).unwrap().connection,
        Connection::Vless {
            transport: Transport::Tcp,
            security: Security::Tls(_),
            ..
        }
    ));
    let p = parse_uri(&format!("{VLESS}&not-a-query-fragment")).unwrap();
    assert!(p.name.ends_with("fragment"));
    let ws = VLESS.replace(
        "type=tcp",
        "type=ws&path=%2Fsocket%3Fed%3D1024&host=cdn.example.invalid",
    );
    match parse_uri(&ws).unwrap().connection {
        Connection::Vless {
            transport: Transport::WebSocket { path, host },
            ..
        } => {
            assert_eq!(path, "/socket?ed=1024");
            assert_eq!(host.unwrap(), "cdn.example.invalid");
        }
        _ => panic!("wrong transport"),
    }
}

#[test]
fn reality_accepts_our_explicit_aliases_and_validates_keys() {
    use base64::Engine;
    let key = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode([42; 32]);
    let uri = format!(
        "vless://11111111-2222-4333-8444-555555555555@example.invalid:443?security=reality&type=tcp&flow=xtls-rprx-vision&sni=example.invalid&fp=chrome&pbk={key}&sid=ab12#Reality"
    );
    assert!(matches!(
        parse_uri(&uri).unwrap().connection,
        Connection::Vless {
            security: Security::Reality { .. },
            vision: true,
            ..
        }
    ));
    for bad in [
        uri.replace("sid=ab12", "sid=abc"),
        uri.replace(&key, "short"),
        uri.replace("type=tcp", "type=ws"),
        uri.replace("&fp=chrome", ""),
    ] {
        assert!(parse_uri(&bad).is_err());
    }
}

#[test]
fn dangerous_ambiguous_or_unsupported_inputs_fail_without_echo() {
    let v = VLESS.split('#').next().unwrap();
    let cases = [
        format!("{v}&sni=other.invalid"),
        format!("{v}&%73ni=other.invalid"),
        format!("{v}&insecure=1"),
        format!("{v}&allowInsecure=1"),
        format!("{v}&security=none"),
        v.replace("type=tcp", "type=xhttp"),
        v.replace("type=tcp", "type=ws&flow=xtls-rprx-vision"),
        v.replace(":443?", "?"),
        v.replace(":443?", ":0?"),
        format!("{v}&unknown=SYNTHETIC_PASSWORD"),
        format!("{v}&sni=%FF"),
        format!("{v}#bad%name"),
        format!("{v}\n"),
        "hysteria2://pw@example.invalid?obfs-password=orphan".into(),
        "hysteria2://pw@example.invalid?obfs=gecko".into(),
        "hysteria2://pw@example.invalid/payload".into(),
    ];
    for uri in cases {
        let err = parse_uri(&uri).err().expect("input must be rejected");
        assert!(!err.to_string().contains("SYNTHETIC_PASSWORD"));
        assert!(!format!("{err:?}").contains("11111111-2222"));
    }
}

#[test]
fn raw_authority_is_checked_before_url_normalization() {
    match parse_uri("hy2://alice:@example.invalid")
        .unwrap()
        .connection
    {
        Connection::Hysteria2 { password, .. } => assert_eq!(password.expose(), "alice:"),
        _ => panic!("wrong protocol"),
    }
    for uri in [
        "hy2://pw@example.invalid:",
        "hy2://pw@example.invalid/discarded/%2e%2e",
        "hy2://p@ss@example.invalid",
        "hy2://pw@%65xample.invalid",
        "hy2://pw@[2001:db8::1]:",
        "vless://11111111-2222-4333-8444-555555555555:@example.invalid:443?security=tls",
    ] {
        assert!(parse_uri(uri).is_err());
    }
}

#[test]
fn unsafe_or_long_uri_labels_fall_back_without_blocking_connections() {
    for label in [
        "SYNTHETIC_PASSWORD".into(),
        "hy2%3A%2F%2FSYNTHETIC_PASSWORD%40example.invalid".into(),
        "x".repeat(81),
        "name%E2%80%AEend".into(),
        "bad%1Bname".into(),
    ] {
        let imported =
            parse_uri(&format!("hy2://SYNTHETIC_PASSWORD@example.invalid#{label}")).unwrap();
        assert_eq!(imported.name, "hysteria2 профиль");
    }
    assert_eq!(parse_uri(HY2).unwrap().name, "Test");
    let v = VLESS.replace("#Vless", "#11111111-2222-4333-8444-555555555555");
    assert_eq!(parse_uri(&v).unwrap().name, "vless профиль");
    let h = "hy2://alice:PRIVATE_PART@example.invalid?obfs=salamander&obfs-password=OBFS_SECRET#PRIVATE_PART";
    assert_eq!(parse_uri(h).unwrap().name, "hysteria2 профиль");
    assert_eq!(
        parse_uri(&h.replace("#PRIVATE_PART", "#OBFS_SECRET"))
            .unwrap()
            .name,
        "hysteria2 профиль"
    );
    let domain = format!("{}.{}.example", "a".repeat(50), "b".repeat(50));
    assert_eq!(
        parse_uri(&format!("hy2://pw@{domain}")).unwrap().name,
        "hysteria2 профиль"
    );
}

#[test]
fn size_limit_and_debug_redaction() {
    assert!(matches!(
        parse_uri(&"x".repeat(MAX_URI_BYTES + 1)),
        Err(Error::Limit)
    ));
    let parsed = parse_uri(HY2).unwrap();
    let debug = format!("{:?}", parsed.connection);
    assert!(!debug.contains("SYNTHETIC_PASSWORD"));
    assert!(debug.contains("REDACTED"));
}
