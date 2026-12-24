//! Exercise the public catalogue and admin form against the same records.
use super::*;

const COURSE: &str = "course_assessment/course";
const REVIEW: &str = "/api/assessment/review/";

impl Client {
    async fn api(&self, method: &str, path: &str, body: Option<Value>) -> Result<Value> {
        let text = self.request(method, path, body, 200).await?;
        Ok(serde_json::from_str::<Value>(&text)?["contents"].take())
    }
}

#[tokio::test]
async fn live_terms_follow_reviews_without_becoming_fixed_offerings() -> Result<()> {
    if std::env::var_os("NWU_INTEGRATION").is_none() {
        return Ok(());
    }
    let app = crate::testing::app().await?;
    let admin = Client::new(&app, true).await?;
    let peer = Client::new(&app, false).await?;
    let tag = &Uuid::new_v4().simple().to_string()[..8];
    let school: i32 = query_scalar("SELECT min(id) FROM course_assessment_school")
        .fetch_one(&app.db)
        .await?;
    let teacher = admin
        .add(
            "course_assessment/teacher",
            json!({"name":format!("教师{tag}"),"school_id":school}),
        )
        .await?;
    let name = format!("学期测试{tag}");
    let terms: Vec<(i32,String)> = query_as(
        "SELECT id,trim(name) FROM course_assessment_semeseter WHERE trim(name)<>'' ORDER BY id LIMIT 3"
    ).fetch_all(&app.db).await?;
    let [(fixed, history), (a, first), (b, second)] = terms.as_slice() else {
        anyhow::bail!("expected three seeded terms")
    };
    let mut course = json!({"action":"save","name":name,"classification":"professional",
        "school_id":school,"teachers":teacher.to_string(),"terms":fixed.to_string()});
    let id = admin.add(COURSE, course.clone()).await?;
    let detail = format!("/api/assessment/course/{id}/");
    let edit = format!("{COURSE}/{id}/change/");
    let mut form = json!({"course":id,"semester":a,"rating":5,"difficulty":4,
                          "grade":3,"homework":1,"reward":5,"content":"测试"});
    let owner = admin.api("POST", REVIEW, Some(form.clone())).await?;
    let page = admin.api("GET", &detail, None).await?;
    assert_eq!(page["semester"], json!([history, first]));
    let html = admin.call(&edit, None, 200).await?;
    assert!(html.contains(&format!("name=\"terms\" value=\"{fixed}\"")));
    admin.edit(COURSE, id, course.clone(), 200).await?;

    form["semester"] = json!(b);
    let mut edit_form = form.clone();
    edit_form["review_id"] = owner["review_id"].clone();
    edit_form["version"] = owner["version"].clone();
    let owner = admin.api("PUT", REVIEW, Some(edit_form)).await?;
    let page = admin.api("GET", &detail, None).await?;
    assert_eq!(page["semester"], json!([history, second]));
    let filter = &page["reviews"]["facets"]["semesters"];
    assert_eq!(filter.as_array().map(Vec::len), Some(1));
    assert_eq!(filter[0]["semester_id"], *b);
    let list = admin
        .api(
            "GET",
            "/api/assessment/courselist/?course_type=professional&page_size=100",
            None,
        )
        .await?;
    let listed = list["results"]
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["id"] == id))
        .context("missing course")?;
    assert_eq!(listed["semester"], format!("{history} {second}"));
    let profile = admin
        .api("GET", &format!("/api/assessment/teacher/{teacher}/"), None)
        .await?;
    assert_eq!(
        profile["course_list"][0]["course"]["semester"],
        format!("{history},{second}")
    );
    let search = admin
        .api(
            "POST",
            "/api/search/",
            Some(json!({"type":"course","keyword":name})),
        )
        .await?;
    assert_eq!(
        search["search_result"][0]["semester"],
        format!("{history} {second}")
    );

    // Another review still supports B after the first author deletes theirs.
    let other = peer.api("POST", REVIEW, Some(form.clone())).await?;
    admin.api("DELETE", REVIEW, Some(owner)).await?;
    assert_eq!(
        peer.api("GET", &detail, None).await?["semester"],
        json!([history, second])
    );
    form["semester"] = json!(fixed);
    form["review_id"] = other["review_id"].clone();
    form["version"] = other["version"].clone();
    let other = peer.api("PUT", REVIEW, Some(form)).await?;
    assert_eq!(
        peer.api("GET", &detail, None).await?["semester"],
        json!([history])
    );
    peer.api("DELETE", REVIEW, Some(other)).await?;
    let page = admin.api("GET", &detail, None).await?;
    assert_eq!(page["semester"], json!([history]));
    assert_eq!(page["reviews"]["facets"]["semesters"], json!([]));

    // A registrar import may add a fixed term while this form is open.
    let html = admin.call(&edit, None, 200).await?;
    let version = html
        .split("name=\"version\" value=\"")
        .nth(1)
        .and_then(|value| value.split('"').next())
        .context("form version")?;
    course["version"] = json!(version);
    query("INSERT INTO course_assessment_course_semester(course_id,semeseter_id) VALUES($1,$2)")
        .bind(id)
        .bind(b)
        .execute(&app.db)
        .await?;
    admin.call(&edit, Some(course), 409).await?;
    assert_eq!(
        admin.api("GET", &detail, None).await?["semester"],
        json!([history, second])
    );
    Ok(())
}
