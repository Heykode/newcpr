use gateway_admin::model::google_profiles::{
    GoogleProfileUpdate, google_profile_totp, parse_google_profiles,
};

#[test]
fn google_profiles_parse_atomically_and_preserve_password_separators() {
    let rows = parse_google_profiles(
        " Test@example.invalid ----pass----word!----jbsw y3dp ehpk 3pxp\r\n\n",
    )
    .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].email, "test@example.invalid");
    assert_eq!(rows[0].password, "pass----word!");
    assert_eq!(rows[0].mfa_secret, "JBSWY3DPEHPK3PXP");
    for bad in [
        "test@example.invalid----password----not-base32",
        "test@example.invalid----password----JBSWY3DPEHPK3PXP\ninvalid-line",
        "test@example.invalid----password----JBSWY3DPEHPK3PXP\nTEST@example.invalid----other----JBSWY3DPEHPK3PXP",
        "test@example.invalid----password----AAAAAAAAAAAAAAAAAB",
    ] {
        assert!(parse_google_profiles(bad).is_err());
    }
}

#[test]
fn google_profiles_totp_matches_rfc6238_vectors_and_rollover() {
    let secret = data_encoding::BASE32_NOPAD.encode(b"12345678901234567890");
    for (time, code) in [
        (59, "287082"),
        (1111111109, "081804"),
        (1111111111, "050471"),
        (1234567890, "005924"),
        (2000000000, "279037"),
        (20000000000, "353130"),
    ] {
        let result = google_profile_totp(&secret, time).unwrap();
        assert_eq!(result.code, code);
        assert_eq!(result.server_time, time);
        assert!(result.expires_at > time && result.expires_at <= time + 30);
    }
    assert_eq!(google_profile_totp(&secret, 60).unwrap().expires_at, 90);
    assert!(google_profile_totp(&secret, -1).is_err());
    assert!(google_profile_totp("invalid", 59).is_err());
}

#[test]
fn google_profiles_update_checks_revision_and_material_without_trimming_password() {
    let mut input = GoogleProfileUpdate {
        id: uuid::Uuid::new_v4().to_string(),
        revision: 1,
        password: " password ".into(),
        mfa_secret: "jbsw y3dp ehpk 3pxp".into(),
        notes: "Personal note".into(),
    };
    input.validate().unwrap();
    assert_eq!(input.password, " password ");
    assert_eq!(input.mfa_secret, "JBSWY3DPEHPK3PXP");
    input.revision = 0;
    assert!(input.validate().is_err());
    input.revision = 1;
    input.password = "bad\npassword".into();
    assert!(input.validate().is_err());
}
