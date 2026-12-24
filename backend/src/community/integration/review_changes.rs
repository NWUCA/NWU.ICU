use super::*;

const REVIEW: &str = "assessment/review/";

#[tokio::test]
async fn stale_edits_deletes_and_visible_search() -> Result<()> {
    if std::env::var_os("NWU_INTEGRATION").is_none() {
        return Ok(());
    }
    let app = crate::testing::app().await?;
    let author = Client::new(&app, false).await?;
    let peer = Client::new(&app, false).await?;
    let tag = &Uuid::new_v4().simple().to_string()[..8];
    let school = author.get("assessment/school/").await?["schools"][0]["id"].clone();
    let teacher = author
        .post(
            "assessment/teacher/",
            json!({"school":school,"name":format!("乙{tag}")}),
            200,
        )
        .await?["teacher_id"]
        .clone();
    let name = format!("评价测试{tag}");
    let course = author
        .post(
            "assessment/course/",
            json!({"school":school,"name":name,
        "classification":"general","teacher_ids":[teacher]}),
            200,
        )
        .await?["course_id"]
        .clone();
    let detail = format!("assessment/course/{course}/");
    let term: i32 = query_scalar("SELECT min(id) FROM course_assessment_semeseter")
        .fetch_one(&app.db)
        .await?;
    let raw = format!(r#"<p>📚重<strong title="hidden{tag}">庆</strong>银行{tag}</p>"#);
    let form = json!({"course":course,"semester":term,"rating":5,"anonymous":false,
        "difficulty":4,"grade":3,"homework":1,"reward":5,"content":raw});
    let original = author.post(REVIEW, form.clone(), 200).await?;
    let first = author.get(&detail).await?;
    assert_eq!(first["request_user_review"]["version"], original["version"]);
    assert!(original["version"].is_string());
    let first_time = first["reviews"]["results"][0]["modified_time"].clone();
    let lookup =
        |keyword: String| peer.post("search/", json!({"keyword":keyword,"type":"review"}), 200);
    for rebuild in [false, true] {
        if rebuild {
            reindex(&app.db).await?;
        }
        for word in ["重庆银行", "chongqingyinhang", "重Qing银Hang"] {
            let result = lookup(format!("{word}{tag}")).await?;
            let hit = &result["search_result"][0];
            assert_eq!(hit["id"], original["review_id"], "{result}");
            assert_eq!(hit["content"], raw);
            assert_eq!(hit["content_highlight_ranges"], json!([[1, 13]]));
        }
        assert_eq!(lookup(format!("hidden{tag}")).await?["total_count"], 0);
        let tags = lookup("strong".to_owned()).await?;
        assert!(
            tags["search_result"]
                .as_array()
                .context("results")?
                .iter()
                .all(|r| r["id"] != original["review_id"])
        );
    }
    let card = || peer.post("search/", json!({"type":"course","keyword":name}), 200);
    let other = peer.post(REVIEW, form.clone(), 200).await?;
    peer.call("DELETE", REVIEW, other, 200).await?;
    assert_eq!(
        card().await?["search_result"][0]["latest_review_time"],
        first_time
    );

    // Missing the original revision (including pre-upgrade tabs) must fail closed.
    author.call("PUT", REVIEW, form.clone(), 409).await?;
    author
        .call(
            "DELETE",
            REVIEW,
            json!({"review_id":original["review_id"]}),
            409,
        )
        .await?;
    let mut old = form.clone();
    old["review_id"] = original["review_id"].clone();
    old["version"] = original["version"].clone();
    let mut private = old.clone();
    private["anonymous"] = json!(true);
    let updated = author.call("PUT", REVIEW, private, 200).await?;
    assert_ne!(original["version"], updated["version"]);
    author.call("PUT", REVIEW, old.clone(), 409).await?;
    author.call("DELETE", REVIEW, original.clone(), 409).await?;
    assert_eq!(
        peer.get(&detail).await?["reviews"]["results"][0]["author"]["id"],
        -1
    );
    author.call("DELETE", REVIEW, updated.clone(), 200).await?;
    assert!(card().await?["search_result"][0]["latest_review_time"].is_null());
    let mut replacement = form;
    replacement["anonymous"] = json!(true);
    replacement["content"] = json!("重发的匿名评价");
    let fresh = author.post(REVIEW, replacement, 200).await?;
    assert_ne!(fresh["review_id"], original["review_id"]);
    // Even a current version cannot retarget an old review ID.
    old["version"] = fresh["version"].clone();
    author.call("PUT", REVIEW, old, 409).await?;
    author.call("DELETE", REVIEW, updated, 409).await?;
    let public = peer.get(&detail).await?;
    let review = &public["reviews"]["results"][0];
    assert_eq!(review["content"], "重发的匿名评价");
    assert_eq!(review["author"]["id"], -1);
    assert!(public["request_user_review"].is_null());
    Ok(())
}
