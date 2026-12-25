use super::*;

#[derive(Clone, Debug, Default)]
pub(crate) struct Options {
    pub categories: Vec<(String, String)>,
    pub low: bool,
}
pub(super) fn available(c: &Value, p: &Value) -> Result<Options, String> {
    Action::Ignore.validate(c)?;
    Action::check_target(c, p)?;
    let mut out = Options::default();
    let Some(list) = p["category_options"].as_array() else {
        return Ok(out);
    };
    let current = field(c, "category_code").ok_or(CHANGED)?;
    if current == "self_sent"
        || p["category_code"] != current
        || !p["is_urgent"].is_boolean()
        || p["is_urgent"] != c["is_urgent"]
    {
        return Err(CHANGED.into());
    }
    let mut seen = BTreeSet::new();
    for item in list {
        let code = field(item, "code").ok_or(CHANGED)?;
        let name = field(item, "name").ok_or(CHANGED)?;
        if !seen.insert(code)
            || code == "self_sent"
            || code.len() > 128
            || name.chars().count() > 80
        {
            return Err(CHANGED.into());
        }
        if current == code {
            out.low = p["can_ignore_low"] == true
                && p["is_urgent"] == false
                && item["is_urgent_default"] == false
                && item["batch_ignorable"] == true;
        }
        if p["can_recategorize"] == true {
            out.categories.push((code.to_owned(), name.to_owned()));
        }
    }
    Ok(out)
}
pub(crate) fn options(card: &Value) -> Result<Options, String> {
    if !crate::PRODUCTION || cfg!(test) {
        return Err("预览模式不可连接工作台".into());
    }
    let id = Action::Ignore.validate(card)?;
    let mut login = production_login()?;
    let (code, p) = login
        .call(&format!("/api/v1/cards/{id}/preflight"), None)
        .ok_or(CHANGED)?;
    if code != 200 {
        return Err(rejected(code));
    }
    available(card, &p)
}
