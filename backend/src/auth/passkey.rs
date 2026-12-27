//! Administrative access requires a live staff session and recent Passkey
//! verification. A credential revision invalidates all outstanding elevations.
use super::*;
use axum::extract::{OriginalUri, Request};
use chrono::{DateTime, Utc};
use serde_cbor_2::Value as Cbor;
use std::time::Duration;
use url::Url;
use webauthn_rs_core::{
    WebauthnCore,
    internals::AuthenticatorData,
    proto::{
        AttestationFormat, Authentication, AuthenticationState, COSEKey, Credential,
        PublicKeyCredential, RegisterPublicKeyCredential, RegisteredExtensions, Registration,
        RegistrationState, UserVerificationPolicy,
    },
};

pub(crate) const BUMP: &str =
    "INSERT INTO management_panel_adminpasskeystate AS s(user_id,revision,updated_at)
    VALUES($1,2,now()) ON CONFLICT(user_id) DO UPDATE SET revision=s.revision+1,updated_at=now()";

pub(crate) const PERMISSIONS: [(&str, &str); 5] = [
    ("moderate_reports", "guestbook.moderate_reports"),
    ("publish_announcements", "guestbook.publish_announcements"),
    ("review_resource_uploads", "common.review_resource_uploads"),
    ("manage_resource_files", "common.manage_resource_files"),
    ("manage_telegram_notifications", crate::admin::PERM),
];

fn staff(actor: &Actor) -> Result<()> {
    if actor.user <= 0 || !actor.staff || actor.session.is_empty() {
        return Err(ApiError::missing());
    }
    Ok(())
}

pub async fn has_perm(app: &App, actor: &Actor, permission: &str) -> Result<bool> {
    if !actor.staff || actor.user <= 0 {
        return Ok(false);
    }
    if actor.superuser {
        return Ok(true);
    }
    if permission.is_empty() {
        return Ok(false);
    }
    let canonical = PERMISSIONS
        .iter()
        .find(|(key, _)| *key == permission)
        .map_or(permission, |p| p.1);
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM nwu_permissions WHERE user_id=$1 AND permission=$2)",
    )
    .bind(actor.user)
    .bind(canonical)
    .fetch_one(&app.db)
    .await?)
}

async fn elevation(app: &App, actor: &Actor) -> Result<Option<DateTime<Utc>>> {
    staff(actor)?;
    Ok(sqlx::query_scalar("UPDATE nwu_sessions s SET elevated_until=now()+interval '10 minutes'
        FROM management_panel_adminpasskeycredential c JOIN management_panel_adminpasskeystate p ON c.user_id=p.user_id
        WHERE s.digest=$1 AND s.user_id=$2 AND s.expires_at>now() AND s.elevated_until>now() AND
        c.user_id=s.user_id AND c.id=s.credential_id AND c.revoked_at IS NULL AND p.revision=s.revision
        RETURNING s.elevated_until")
        .bind(&actor.session).bind(actor.user).fetch_optional(&app.db).await?)
}

pub(crate) async fn require_staff(app: &App, actor: &Actor) -> Result<()> {
    if elevation(app, actor).await?.is_none() {
        return Err(ApiError::new(
            403,
            "auth",
            "admin_passkey_required",
            "请使用 Passkey 验证管理员身份",
        ));
    }
    Ok(())
}

/// Empty permission is reserved for superuser-only operations. A staff
/// console request uses require_staff and checks each capability separately.
pub async fn require_admin(app: &App, actor: &Actor, permission: &str) -> Result<()> {
    require_staff(app, actor).await?;
    if !has_perm(app, actor, permission).await? {
        return Err(ApiError::new(
            403,
            "auth",
            "admin_permission_denied",
            "没有执行此管理操作的权限",
        ));
    }
    Ok(())
}

pub(super) async fn session(State(app): State<App>, Extension(actor): Extension<Actor>) -> Result {
    let until = elevation(&app, &actor).await?;
    let (count,permissions):(i64,Vec<String>)=sqlx::query_as("SELECT
        (SELECT count(*) FROM management_panel_adminpasskeycredential WHERE user_id=$1 AND revoked_at IS NULL),
        ARRAY(SELECT permission FROM nwu_permissions WHERE user_id=$1)")
        .bind(actor.user).fetch_one(&app.db).await?;
    // Monitoring is a site-wide view, never delegated to a staff permission.
    let mut flags = json!({"view_monitoring": actor.superuser});
    for (key, permission) in PERMISSIONS {
        flags[key] = json!(actor.superuser || permissions.iter().any(|p| p == permission));
    }
    Ok(ok(
        json!({"passkey_count":count,"passkey_enrolled":count>0,"elevated":until.is_some(),
        "elevated_until":until.map(|dt|dt.timestamp_millis() as f64/1000.),"permissions":flags}),
    ))
}

fn bad() -> ApiError {
    ApiError::new(
        400,
        "passkey",
        "passkey_verification_failed",
        "Passkey 验证失败，请重试",
    )
}

fn rp() -> Result<(WebauthnCore, String)> {
    let frontend = env("FRONTEND_URL", "http://localhost:5173");
    let base = Url::parse(&frontend).map_err(anyhow::Error::from)?;
    let rp = env("WEBAUTHN_RP_ID", base.host_str().unwrap_or_default());
    let name = env("WEBAUTHN_RP_NAME", &env("WEBSITE_NAME", "本站"));
    if rp.is_empty() || rp.contains(['/', ':', ',', ' ']) {
        return Err(ApiError::internal());
    }
    let mut origins = Vec::new();
    for value in env("WEBAUTHN_EXPECTED_ORIGINS", &frontend).split(',') {
        let origin = Url::parse(value.trim()).map_err(anyhow::Error::from)?;
        let host = origin.host_str().ok_or_else(ApiError::internal)?;
        let local = flag("DEBUG", false)
            && matches!(host, "localhost" | "127.0.0.1" | "[::1]")
            && origin.scheme() == "http";
        if (origin.scheme() != "https" && !local)
            || !origin.username().is_empty()
            || origin.password().is_some()
            || origin.path() != "/"
            || origin.query().is_some()
            || origin.fragment().is_some()
            || (host != rp && !host.ends_with(&format!(".{rp}")))
        {
            return Err(ApiError::internal());
        }
        origins.push(origin);
    }
    // The low-level API permits importing historical CBOR keys and checking
    // live counters in the same transaction as the elevation. Origins are exact.
    Ok((
        WebauthnCore::new_unsafe_experts_only(
            &name,
            &rp,
            origins,
            Duration::from_secs(300),
            Some(false),
            Some(false),
        ),
        rp,
    ))
}

async fn save(
    app: &App,
    actor: &Actor,
    kind: &str,
    data: Value,
    enrollment: Option<i32>,
    name: &str,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO nwu_ceremonies(session_digest,kind,session_data,enrollment_id,name,expires_at)
        VALUES($1,$2,$3,$4,$5,now()+interval '5 minutes') ON CONFLICT(session_digest) DO UPDATE
        SET kind=$2,session_data=$3,enrollment_id=$4,name=$5,expires_at=excluded.expires_at",
    )
    .bind(&actor.session)
    .bind(kind)
    .bind(data)
    .bind(enrollment)
    .bind(name)
    .execute(&app.db)
    .await?;
    Ok(())
}

pub(super) async fn register(
    State(app): State<App>,
    Extension(actor): Extension<Actor>,
    Input(data): Input,
) -> Result {
    staff(&actor)?;
    limit(&app, &actor, "admin_passkey").await?;
    let name = field(&data, "name");
    let code = field(&data, "enrollment_code");
    if name.is_empty() || name.chars().count() > 100 {
        return Err(ApiError::invalid("name"));
    }
    if code.is_empty() || code.len() > 128 {
        return Err(ApiError::invalid("enrollment_code"));
    }
    let (id, uuid, username, display): (i32, Uuid, String, String) = sqlx::query_as(
        "SELECT e.id,u.uuid,u.username,coalesce(nullif(u.nickname,''),u.username)
         FROM management_panel_adminpasskeyenrollment e JOIN user_user u ON u.id=e.user_id
         WHERE u.id=$1 AND e.token_digest=$2 AND e.used_at IS NULL AND e.expires_at>now()",
    )
    .bind(actor.user)
    .bind(digest(code))
    .fetch_optional(&app.db)
    .await?
    .ok_or_else(bad)?;
    let excluded: Vec<Vec<u8>> = sqlx::query_scalar(
        "SELECT credential_id FROM management_panel_adminpasskeycredential
        WHERE user_id=$1 AND revoked_at IS NULL",
    )
    .bind(actor.user)
    .fetch_all(&app.db)
    .await?;
    let (service, rp) = rp()?;
    let builder = service
        .new_challenge_register_builder(uuid.as_bytes(), &username, &display)
        .map_err(|_| bad())?
        .user_verification_policy(UserVerificationPolicy::Required)
        .exclude_credentials(Some(excluded.into_iter().map(Into::into).collect()));
    let (options, state) = service
        .generate_challenge_register(builder)
        .map_err(|_| bad())?;
    save(
        &app,
        &actor,
        "registration",
        json!({"rp":rp,"state":state}),
        Some(id),
        name,
    )
    .await?;
    let mut options = serde_json::to_value(options.public_key)?;
    // Keep browser discovery working for software passkeys. Server-side
    // ceremony state remains Required, independent of these UI preferences.
    options["authenticatorSelection"]["userVerification"] = json!("preferred");
    options["authenticatorSelection"]["residentKey"] = json!("preferred");
    Ok(ok(options))
}

pub(super) async fn authenticate(
    State(app): State<App>,
    Extension(actor): Extension<Actor>,
) -> Result {
    staff(&actor)?;
    limit(&app, &actor, "admin_passkey").await?;
    let entries:Vec<(Vec<u8>,Value)>=sqlx::query_as("SELECT credential_id,transports
        FROM management_panel_adminpasskeycredential WHERE user_id=$1 AND revoked_at IS NULL ORDER BY id DESC")
        .bind(actor.user).fetch_all(&app.db).await?;
    if entries.is_empty() {
        return Err(ApiError::new(
            409,
            "passkey",
            "passkey_not_enrolled",
            "管理员尚未绑定 Passkey",
        ));
    }
    let (service, rp) = rp()?;
    let builder = service
        .new_challenge_authenticate_builder(Vec::new(), Some(UserVerificationPolicy::Required))
        .map_err(|_| bad())?;
    let (options, state) = service
        .generate_challenge_authenticate(builder)
        .map_err(|_| bad())?;
    let allowed: Vec<Value> = entries
        .into_iter()
        .map(|(id, transports)| {
            json!({
                "type":"public-key","id":URL_SAFE_NO_PAD.encode(id),"transports":transports
            })
        })
        .collect();
    save(
        &app,
        &actor,
        "authentication",
        json!({"rp":rp,"state":state,"allow":allowed}),
        None,
        "",
    )
    .await?;
    let mut options = serde_json::to_value(options.public_key)?;
    options["userVerification"] = json!("preferred");
    options["allowCredentials"] = Value::Array(allowed);
    Ok(ok(options))
}

#[derive(sqlx::FromRow)]
struct Ceremony {
    kind: String,
    session_data: Value,
    enrollment_id: Option<i64>,
    name: String,
}

pub(super) async fn verify(
    State(app): State<App>,
    Extension(actor): Extension<Actor>,
    OriginalUri(uri): OriginalUri,
    req: Request,
) -> Result {
    staff(&actor)?;
    limit(&app, &actor, "admin_passkey").await?;
    // Consume first, before parsing untrusted input and outside the transaction.
    let mut ceremony: Ceremony = sqlx::query_as(
        "DELETE FROM nwu_ceremonies WHERE session_digest=$1 AND expires_at>now()
        RETURNING kind,session_data,enrollment_id,name",
    )
    .bind(&actor.session)
    .fetch_optional(&app.db)
    .await?
    .ok_or_else(bad)?;
    let (service, rp) = rp()?;
    let registering = uri.path().contains("/registration/");
    if ceremony.kind
        != if registering {
            "registration"
        } else {
            "authentication"
        }
        || ceremony.session_data["rp"] != rp
    {
        return Err(bad());
    }
    let body = axum::body::to_bytes(req.into_body(), 256 << 10)
        .await
        .map_err(|_| bad())?;
    let mut data: Value = serde_json::from_slice(&body).map_err(|_| bad())?;
    let raw = data.get_mut("credential").ok_or_else(bad)?.take();
    if raw["type"] != "public-key" || raw["id"] != raw["rawId"] {
        return Err(bad());
    }
    let mut tx = app.db.begin().await?;
    let uuid:Uuid=sqlx::query_scalar("SELECT uuid FROM user_user WHERE id=$1 AND is_staff AND is_active AND NOT suspended FOR UPDATE")
        .bind(actor.user).fetch_optional(&mut *tx).await?.ok_or_else(bad)?;
    let credential = if registering {
        enroll(&mut tx, actor.user, &service, &mut ceremony, raw).await?
    } else {
        assertion(&mut tx, actor.user, uuid, &service, &mut ceremony, raw).await?
    };
    let session = token();
    let until:DateTime<Utc>=sqlx::query_scalar("WITH previous AS (
        DELETE FROM nwu_sessions WHERE digest=$1 AND user_id=$2 AND expires_at>now() RETURNING user_id)
        INSERT INTO nwu_sessions(digest,user_id,expires_at,credential_id,revision,elevated_until)
        SELECT $3,p.user_id,now()+interval '14 days',$4,s.revision,now()+interval '10 minutes'
        FROM previous p JOIN management_panel_adminpasskeystate s ON s.user_id=p.user_id RETURNING elevated_until")
        .bind(&actor.session).bind(actor.user).bind(digest(&session)).bind(credential)
        .fetch_optional(&mut *tx).await?.ok_or_else(bad)?;
    tx.commit().await?;
    let result = if registering {
        (
            StatusCode::CREATED,
            ok(json!({"credential":{"id":credential,"name":ceremony.name},"elevated_until":until})),
        )
            .into_response()
    } else {
        ok(json!({"elevated_until":until}))
    };
    session::rotate_session(result, &session)
}

fn cose_key(bytes: &[u8]) -> Result<COSEKey> {
    let cbor: Cbor = serde_cbor_2::from_slice(bytes).map_err(|_| bad())?;
    COSEKey::try_from(&cbor).map_err(|_| bad())
}

fn registration_key(
    response: &RegisterPublicKeyCredential,
    credential: &Credential,
) -> Result<Vec<u8>> {
    let Cbor::Map(map) =
        serde_cbor_2::from_slice(&response.response.attestation_object).map_err(|_| bad())?
    else {
        return Err(bad());
    };
    let Some(Cbor::Bytes(bytes)) = map.get(&Cbor::Text("authData".into())) else {
        return Err(bad());
    };
    let parsed =
        AuthenticatorData::<Registration>::try_from(bytes.as_slice()).map_err(|_| bad())?;
    let key = parsed.acd.ok_or_else(bad)?.credential_pk;
    if COSEKey::try_from(&key).map_err(|_| bad())? != credential.cred
        || !parsed.user_present
        || !parsed.user_verified
    {
        return Err(bad());
    }
    serde_cbor_2::to_vec(&key).map_err(|_| bad())
}

async fn enroll(
    db: &mut PgConnection,
    id: i32,
    service: &WebauthnCore,
    ceremony: &mut Ceremony,
    raw: Value,
) -> Result<i32> {
    let response: RegisterPublicKeyCredential = serde_json::from_value(raw).map_err(|_| bad())?;
    let state: RegistrationState =
        serde_json::from_value(ceremony.session_data["state"].take()).map_err(|_| bad())?;
    let credential = service
        .register_credential(&response, &state, None)
        .map_err(|_| bad())?;
    if !credential.user_verified || credential.cred_id.as_slice() != response.raw_id.as_slice() {
        return Err(bad());
    }
    let bytes = registration_key(&response, &credential)?;
    let used = sqlx::query(
        "UPDATE management_panel_adminpasskeyenrollment SET used_at=now()
        WHERE id=$1 AND user_id=$2 AND expires_at>now() AND used_at IS NULL",
    )
    .bind(ceremony.enrollment_id.ok_or_else(bad)?)
    .bind(id)
    .execute(&mut *db)
    .await?;
    if used.rows_affected() != 1 {
        return Err(bad());
    }
    let key=sqlx::query_scalar("INSERT INTO management_panel_adminpasskeycredential
        (user_id,name,credential_id,public_key,sign_count,transports,backup_eligible,created_at,last_used_at)
        VALUES($1,$2,$3,$4,$5,$6,$7,now(),now()) RETURNING id")
        .bind(id).bind(&ceremony.name).bind(credential.cred_id.as_slice()).bind(bytes)
        .bind(i64::from(credential.counter)).bind(json!(credential.transports.unwrap_or_default())).bind(credential.backup_eligible)
        .fetch_one(&mut *db).await.map_err(|e| if unique(&e){bad()}else{e.into()})?;
    sqlx::query(BUMP).bind(id).execute(db).await?;
    Ok(key)
}

async fn assertion(
    db: &mut PgConnection,
    id: i32,
    uuid: Uuid,
    service: &WebauthnCore,
    ceremony: &mut Ceremony,
    raw: Value,
) -> Result<i32> {
    let response: PublicKeyCredential = serde_json::from_value(raw).map_err(|_| bad())?;
    let mut state: AuthenticationState =
        serde_json::from_value(ceremony.session_data["state"].take()).map_err(|_| bad())?;
    if response
        .get_user_unique_id()
        .is_some_and(|v| v != uuid.as_bytes())
        || !ceremony.session_data["allow"]
            .as_array()
            .is_some_and(|list| list.iter().any(|v| v["id"] == response.id))
    {
        return Err(bad());
    }
    let row:Option<(i32,Vec<u8>,i64,Option<bool>)>=sqlx::query_as("SELECT id,public_key,sign_count,backup_eligible
        FROM management_panel_adminpasskeycredential WHERE user_id=$1 AND credential_id=$2 AND revoked_at IS NULL FOR UPDATE")
        .bind(id).bind(response.get_credential_id()).fetch_optional(&mut *db).await?;
    let (key, bytes, counter, eligible) = row.ok_or_else(bad)?;
    let auth = AuthenticatorData::<Authentication>::try_from(
        response.response.authenticator_data.as_slice(),
    )
    .map_err(|_| bad())?;
    if !auth.user_present || !auth.user_verified {
        return Err(bad());
    }
    state.set_allowed_credentials(vec![Credential {
        cred_id: response.get_credential_id().into(),
        cred: cose_key(&bytes)?,
        counter: counter.try_into().map_err(|_| bad())?,
        transports: None,
        user_verified: true,
        backup_eligible: eligible.unwrap_or(auth.backup_eligible),
        backup_state: false,
        registration_policy: UserVerificationPolicy::Required,
        extensions: RegisteredExtensions::none(),
        attestation: Default::default(),
        attestation_format: AttestationFormat::None,
    }]);
    let result = service
        .authenticate_credential(&response, &state)
        .map_err(|_| bad())?;
    if !result.user_verified() {
        return Err(bad());
    }
    sqlx::query("UPDATE management_panel_adminpasskeycredential SET sign_count=$1,backup_eligible=$2,last_used_at=now() WHERE id=$3")
        .bind(i64::from(result.counter())).bind(result.backup_eligible()).bind(key).execute(db).await?;
    Ok(key)
}
