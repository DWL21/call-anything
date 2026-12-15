use super::*;

/// Only the items changed by this utterance are replaced. Counts are absolute.
#[derive(Clone, Default, Debug, PartialEq)]
pub struct Draft {
    items: Vec<(String, u64)>,
    method: String,
}

impl Draft {
    pub fn summary(&self) -> String {
        let mut fields = self
            .items
            .iter()
            .map(|(name, n)| format!("{name} {n}개"))
            .collect::<Vec<_>>();
        if !self.method.is_empty() {
            fields.push(self.method.clone());
        }
        fields.join(", ")
    }

    pub fn patch(&self, change: &Value) -> Result<Self> {
        let mut next = self.clone();
        let mut names = std::collections::HashSet::new();
        let mut edited = false;
        if let Some(items) = change.get("items") {
            for item in items.as_array().ok_or_else(|| anyhow::anyhow!("items"))? {
                let name = item["name"].as_str().unwrap_or_default().trim();
                let name = match name.replace(' ', "").as_str() {
                    "공기밥" | "꽁기밥" | "공깃밥" => "공깃밥",
                    _ => name,
                };
                let n = item["count"]
                    .as_u64()
                    .ok_or_else(|| anyhow::anyhow!("quantity"))?;
                ensure!(
                    !name.is_empty()
                        && name.chars().count() <= 42
                        && !name.chars().any(char::is_control)
                        && n <= 999
                );
                let normalized = name.replace(' ', "");
                ensure!(names.insert(normalized.clone()));
                if let Some(i) = next
                    .items
                    .iter()
                    .position(|(s, _)| s.replace(' ', "") == normalized)
                {
                    if n == 0 {
                        next.items.remove(i);
                    } else {
                        next.items[i].1 = n;
                    }
                } else {
                    ensure!(n > 0);
                    next.items.push((name.to_owned(), n));
                }
                edited = true;
            }
        }
        if let Some(method) = change["method"].as_str().filter(|m| !m.is_empty()) {
            ensure!(matches!(method, "포장" | "배달" | "매장"));
            next.method = method.to_owned();
            edited = true;
        }
        ensure!(edited && next.items.len() <= 24 && next.summary().chars().count() <= 420);
        if next.items.is_empty() && !self.items.is_empty() {
            next.method.clear();
        }
        Ok(next)
    }

    pub fn reply(&self, review: bool) -> String {
        let summary = self.summary();
        if summary.is_empty() {
            return if review {
                "지금은 주문 초안이 비어 있어요."
            } else {
                "주문 초안을 지웠어요."
            }
            .into();
        }
        if self.items.is_empty() {
            return format!("네, {}이시군요. 어떤 메뉴로 할까요?", self.method);
        }
        let items = self
            .items
            .iter()
            .map(|(name, n)| {
                let quantity = match n {
                    1 => "한".into(),
                    2 => "두".into(),
                    3 => "세".into(),
                    4 => "네".into(),
                    _ => n.to_string(),
                };
                format!("{name} {quantity} 개")
            })
            .collect::<Vec<_>>()
            .join(if self.items.len() == 2 { "에 " } else { ", " });
        let method = match self.method.as_str() {
            "포장" => ", 포장",
            "배달" => ", 배달",
            "매장" => ", 매장에서 드시는 걸로",
            _ => "",
        };
        if review {
            format!("{items}{method}, 이렇게 말씀하셨어요.")
        } else {
            format!("네, {items}{method} 맞나요?")
        }
    }
}

#[test]
fn edits_are_atomic_and_preserve_other_items() {
    let initial=Draft::default().patch(&json!({"items":[{"name":"김치찌개","count":2},{"name":"된장찌개","count":1}],"method":"포장"})).unwrap();
    let edited = initial
        .patch(&json!({"items":[{"name":"김치 찌개","count":1},{"name":"공깃밥","count":2}]}))
        .unwrap();
    assert_eq!(
        edited.summary(),
        "김치찌개 1개, 된장찌개 1개, 공깃밥 2개, 포장"
    );
    assert!(
        edited
            .patch(&json!({"items":[{"name":"김치찌개","count":0},{"name":"공깃밥","count":-1}]}))
            .is_err()
    );
    let removed = edited
        .patch(&json!({"items":[{"name":"공기밥","count":0}]}))
        .unwrap();
    assert_eq!(removed.summary(), "김치찌개 1개, 된장찌개 1개, 포장");
    assert!(
        removed
            .patch(&json!({"items":[{"name":"없는 메뉴","count":0}]}))
            .is_err()
    );
}
