use time::OffsetDateTime;
use uuid::Uuid;

use crate::shared::{FieldError, PageRequest};

const SKU_MAX: usize = 64;
const NAME_MAX: usize = 200;
const SEARCH_MAX: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Product {
    pub id: Uuid,
    pub sku: String,
    pub name: String,
    pub price: i64,
    pub created_at: OffsetDateTime,
    pub updated_at: OffsetDateTime,
}

pub struct ProductInput {
    pub sku: String,
    pub name: String,
    pub price: i64,
}

/// Repositories accept only this type, so unvalidated input cannot be stored.
pub struct ValidProduct {
    sku: String,
    name: String,
    price: i64,
}

impl ProductInput {
    pub fn validate(self) -> Result<ValidProduct, Vec<FieldError>> {
        let sku = self.sku.trim();
        let name = self.name.trim();
        let errors: Vec<_> = [check_sku(sku), check_name(name), check_price(self.price)]
            .into_iter()
            .flatten()
            .collect();
        if !errors.is_empty() {
            return Err(errors);
        }
        Ok(ValidProduct {
            sku: sku.to_ascii_uppercase(),
            name: name.to_owned(),
            price: self.price,
        })
    }
}

fn check_sku(sku: &str) -> Option<FieldError> {
    let allowed = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
    if sku.is_empty() {
        Some(FieldError::required("sku"))
    } else if sku.chars().count() > SKU_MAX {
        Some(FieldError::too_long("sku", SKU_MAX))
    } else if !sku.chars().all(allowed) {
        let rule = "may contain only letters, digits, - and _";
        Some(FieldError::invalid_format("sku", rule))
    } else {
        None
    }
}

fn check_name(name: &str) -> Option<FieldError> {
    if name.is_empty() {
        Some(FieldError::required("name"))
    } else {
        check_text("name", name, NAME_MAX)
    }
}

// PostgreSQL text cannot hold NUL, so it is rejected here instead of failing as a server error.
fn check_text(field: &'static str, text: &str, max: usize) -> Option<FieldError> {
    if text.chars().count() > max {
        Some(FieldError::too_long(field, max))
    } else if text.contains('\0') {
        let rule = "must not contain NUL characters";
        Some(FieldError::invalid_format(field, rule))
    } else {
        None
    }
}

fn check_price(price: i64) -> Option<FieldError> {
    (price < 0).then(|| FieldError::out_of_range("price", "must be at least 0"))
}

impl ValidProduct {
    pub fn sku(&self) -> &str {
        &self.sku
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn price(&self) -> i64 {
        self.price
    }
}

pub struct ProductQuery {
    page: PageRequest,
    search: Option<String>,
}

impl ProductQuery {
    pub fn new(page: PageRequest, search: Option<String>) -> Result<Self, Vec<FieldError>> {
        let search = search
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        if let Some(error) = search
            .as_deref()
            .and_then(|s| check_text("search", s, SEARCH_MAX))
        {
            return Err(vec![error]);
        }
        Ok(Self { page, search })
    }

    pub fn page(&self) -> PageRequest {
        self.page
    }

    pub fn search(&self) -> Option<&str> {
        self.search.as_deref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(sku: &str, name: &str, price: i64) -> ProductInput {
        ProductInput {
            sku: sku.into(),
            name: name.into(),
            price,
        }
    }

    fn page() -> PageRequest {
        PageRequest::new(1, 20).unwrap()
    }

    #[test]
    fn normalizes_valid_input() {
        let valid = input(" abc-1_x ", "  Kopi  ", 0).validate().unwrap();
        assert_eq!(
            (valid.sku(), valid.name(), valid.price()),
            ("ABC-1_X", "Kopi", 0)
        );
    }

    #[test]
    fn rejects_invalid_fields() {
        let long_sku = "A".repeat(65);
        let long_name = "é".repeat(201);
        let cases = [
            (input("", "Kopi", 1), "sku", "required"),
            (input("   ", "Kopi", 1), "sku", "required"),
            (input(&long_sku, "Kopi", 1), "sku", "too_long"),
            (input("A B", "Kopi", 1), "sku", "invalid_format"),
            (input("É1", "Kopi", 1), "sku", "invalid_format"),
            (input("A", "", 1), "name", "required"),
            (input("A", &long_name, 1), "name", "too_long"),
            (input("A", "Ko\0pi", 1), "name", "invalid_format"),
            (input("A", "Kopi", -1), "price", "out_of_range"),
        ];
        for (case, field, code) in cases {
            let label = format!("{:?}/{:?}", case.sku, case.name);
            let errors = case.validate().err().unwrap();
            let found: Vec<_> = errors.iter().map(|e| (e.field, e.code)).collect();
            assert_eq!(found, [(field, code)], "{label}");
        }
    }

    #[test]
    fn lengths_count_characters_not_bytes() {
        assert!(
            input(&"A".repeat(64), &"é".repeat(200), 1)
                .validate()
                .is_ok()
        );
    }

    #[test]
    fn reports_every_invalid_field() {
        assert_eq!(input("", "", -1).validate().err().unwrap().len(), 3);
    }

    #[test]
    fn search_is_trimmed_and_optional() {
        let query = ProductQuery::new(page(), Some(" kopi ".into())).unwrap();
        assert_eq!(query.search(), Some("kopi"));
        let query = ProductQuery::new(page(), Some("  ".into())).unwrap();
        assert_eq!(query.search(), None);
        assert_eq!(ProductQuery::new(page(), None).unwrap().search(), None);
    }

    #[test]
    fn rejects_unusable_search() {
        for (search, code) in [
            ("a\0".to_string(), "invalid_format"),
            ("a".repeat(201), "too_long"),
        ] {
            let errors = ProductQuery::new(page(), Some(search)).err().unwrap();
            assert_eq!((errors[0].field, errors[0].code), ("search", code));
        }
    }
}
