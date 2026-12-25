use super::*;

const COURSE: &str = "course_assessment/course";
const INBOX: &str = "course_assessment/classification";
const CREATE: &str = "/api/assessment/course/";

#[tokio::test]
async fn public_and_admin_courses_share_identity_and_correction_queue() -> Result<()> {
    if std::env::var_os("NWU_INTEGRATION").is_none() {
        return Ok(());
    }
    let app = crate::testing::app().await?;
    let root = Client::new(&app, true).await?;
    let peer = Client::new(&app, false).await?;
    let tag = &Uuid::new_v4().simple().to_string()[..8];
    let school = root
        .add(
            "course_assessment/school",
            json!({"name":format!("学院{tag}")}),
        )
        .await?;
    let mut teachers = Vec::new();
    for name in ["甲", "乙"] {
        teachers.push(
            root.add(
                "course_assessment/teacher",
                json!({"name":name,"school_id":school}),
            )
            .await?,
        );
    }
    let (a, b) = (teachers[0], teachers[1]);
    let name = format!("Math({tag})");
    let full = format!("Math（{tag}）");
    let new = |ids: Vec<i32>| json!({"school":school,"name":full,"classification":"general","teacher_ids":ids});
    let mut ids = Vec::new();
    for team in [vec![a], vec![b], vec![a, b]] {
        let saved = peer.api("POST", CREATE, Some(new(team))).await?;
        ids.push(i32::try_from(
            saved["course_id"].as_i64().context("missing course ID")?,
        )?);
    }
    let id = ids[2];
    query("UPDATE course_assessment_course SET name=$1 WHERE id=$2")
        .bind(format!("　{full}\t"))
        .bind(id)
        .execute(&app.db)
        .await?;
    let mut duplicate = new(vec![b, a, b]);
    duplicate["classification"] = json!("required");
    duplicate["name"] = json!(name);
    let conflict = peer.request("POST", CREATE, Some(duplicate), 400).await?;
    assert!(conflict.contains("course_has_exist"));
    let matches = format!("{CREATE}matches/?school={school}&name=Math%28{tag}%29");
    let result = peer.api("GET", &matches, None).await?;
    let rows = result["results"].as_array().context("matches")?;
    assert_eq!(rows.len(), 3);
    assert_eq!(
        rows[2]["teachers"],
        json!([{"id":a,"name":"甲"},{"id":b,"name":"乙"}])
    );
    assert_eq!(rows[2]["classification"], "general");
    let detail = peer.api("GET", &format!("{CREATE}{id}/"), None).await?;
    let others = detail["other_dup_name_course"]
        .as_array()
        .context("related")?;
    assert_eq!(others.len(), 2);
    assert_eq!(others[0]["school"], format!("学院{tag}"));

    let form = json!({"action":"save","school_id":school,"name":name,"classification":"required","teachers":format!("{b},{a}")});
    root.call(&format!("{COURSE}/add/"), Some(form.clone()), 400)
        .await?;
    root.edit(COURSE, ids[0], form.clone(), 400).await?;
    let mut other = form;
    other["school_id"] = json!(
        root.add(
            "course_assessment/school",
            json!({"name":format!("另一学院{tag}")})
        )
        .await?
    );
    root.add(COURSE, other).await?;
    assert_eq!(peer.api("GET", &matches, None).await?, result);

    let path = format!("{CREATE}{id}/classification-request/");
    let proposal = |kind: &str| {
        json!({"classification":kind,"expected_classification":"general",
        "school":school,"name":name,"teacher_ids":[b,a]})
    };
    let mut stale = proposal("required");
    stale["teacher_ids"] = json!([a]);
    peer.request("POST", &path, Some(stale), 409).await?;
    for invalid in ["general", "unknown"] {
        peer.request("POST", &path, Some(proposal(invalid)), 400)
            .await?;
    }
    let (one, two) = tokio::join!(
        peer.api("POST", &path, Some(proposal("required"))),
        root.api("POST", &path, Some(proposal("required"))),
    );
    one?;
    two?;
    let pending = || {
        query_as::<_,(i32,String)>("SELECT id,proposed FROM nwu_course_classification_requests WHERE course_id=$1 ORDER BY id").bind(id).fetch_all(&app.db)
    };
    let queue = pending().await?;
    assert_eq!(queue.len(), 1);
    let ticket = queue[0].0;
    let inbox_item = format!("{INBOX}/{ticket}/change/");
    peer.call(&inbox_item, None, 404).await?;
    let html = root.call(&inbox_item, None, 200).await?;
    assert!(html.contains("通识") && html.contains("必修") && html.contains("甲、乙"));
    assert_eq!(peer.api("GET", &matches, None).await?, result);
    peer.api("POST", &path, Some(proposal("optional"))).await?;
    let other_ticket = pending().await?[1].0;
    root.edit(INBOX, other_ticket, json!({"action":"dismiss"}), 200)
        .await?;
    assert_eq!(pending().await?, queue);
    peer.api("POST", &path, Some(proposal("english"))).await?;
    root.edit(
        INBOX,
        ticket,
        json!({"action":"approve","proposed":"pe"}),
        200,
    )
    .await?;
    assert!(pending().await?.is_empty());
    peer.request("POST", &path, Some(proposal("optional")), 409)
        .await?;
    let updated = peer.api("GET", &matches, None).await?;
    assert_eq!(updated["results"][2]["classification"], "required");
    assert_eq!(updated["results"][2]["id"], id);
    assert_eq!(updated["results"][0]["classification"], "general");
    assert_eq!(updated["results"][2]["teachers"], rows[2]["teachers"]);
    Ok(())
}
