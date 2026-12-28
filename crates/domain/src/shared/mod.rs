#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldError {
    pub field: &'static str,
    pub code: &'static str,
    pub message: String,
}

impl FieldError {
    pub(crate) fn required(field: &'static str) -> Self {
        Self::new(field, "required", format!("{field} is required"))
    }

    pub(crate) fn too_long(field: &'static str, max: usize) -> Self {
        let message = format!("{field} must be at most {max} characters");
        Self::new(field, "too_long", message)
    }

    pub(crate) fn invalid_format(field: &'static str, rule: &str) -> Self {
        Self::new(field, "invalid_format", format!("{field} {rule}"))
    }

    pub(crate) fn out_of_range(field: &'static str, rule: &str) -> Self {
        Self::new(field, "out_of_range", format!("{field} {rule}"))
    }

    fn new(field: &'static str, code: &'static str, message: String) -> Self {
        Self {
            field,
            code,
            message,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageRequest {
    page: i64,
    limit: i64,
    offset: i64,
}

impl PageRequest {
    pub const DEFAULT_LIMIT: i64 = 20;
    pub const MAX_LIMIT: i64 = 100;

    pub fn new(page: i64, limit: i64) -> Result<Self, Vec<FieldError>> {
        let mut errors = Vec::new();
        if page < 1 {
            errors.push(FieldError::out_of_range("page", "must be at least 1"));
        }
        if !(1..=Self::MAX_LIMIT).contains(&limit) {
            let rule = format!("must be between 1 and {}", Self::MAX_LIMIT);
            errors.push(FieldError::out_of_range("limit", &rule));
        }
        if !errors.is_empty() {
            return Err(errors);
        }
        let offset = (page - 1)
            .checked_mul(limit)
            .ok_or_else(|| vec![FieldError::out_of_range("page", "is too large")])?;
        Ok(Self {
            page,
            limit,
            offset,
        })
    }

    pub fn page(self) -> i64 {
        self.page
    }

    pub fn limit(self) -> i64 {
        self.limit
    }

    pub fn offset(self) -> i64 {
        self.offset
    }
}

#[derive(Debug, Clone)]
pub struct Page<T> {
    pub items: Vec<T>,
    pub total: i64,
    pub request: PageRequest,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offset_follows_page_and_limit() {
        assert_eq!(PageRequest::new(1, 20).unwrap().offset(), 0);
        assert_eq!(PageRequest::new(3, 20).unwrap().offset(), 40);
    }

    #[test]
    fn reports_page_and_limit_together() {
        let errors = PageRequest::new(0, 101).unwrap_err();
        let found: Vec<_> = errors.iter().map(|e| (e.field, e.code)).collect();
        assert_eq!(found, [("page", "out_of_range"), ("limit", "out_of_range")]);
    }

    #[test]
    fn limit_bounds() {
        assert!(PageRequest::new(1, 1).is_ok());
        assert!(PageRequest::new(1, 100).is_ok());
        assert_eq!(PageRequest::new(1, 0).unwrap_err()[0].field, "limit");
    }

    #[test]
    fn rejects_a_page_whose_offset_overflows() {
        let errors = PageRequest::new(i64::MAX, 100).unwrap_err();
        assert_eq!((errors[0].field, errors[0].code), ("page", "out_of_range"));
    }
}
