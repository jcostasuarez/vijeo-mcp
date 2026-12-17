//! Canonical Vijeo-Designer 6.3 identifier and reserved-word validation helpers.

use crate::{VijeoError, VijeoResult};

/// Canonical 111 reserved words in Vijeo-Designer 6.3 (Appendix 3 "Reserved Words"):
/// disallowed as variable or folder names (case-insensitive).
pub const RESERVED_WORDS: &[&str] = &[
    "abstract",
    "APPLICATION_BUILD_DATE",
    "APPLICATION_BUILD_TIME",
    "array",
    "assert",
    "bitfield16",
    "bitfield32",
    "blockdint",
    "blockfloat",
    "blockint",
    "blockinteger",
    "blockudint",
    "blockuint",
    "bool",
    "boolean",
    "bottom",
    "break",
    "BUILD_NUM",
    "byte",
    "case",
    "catch",
    "char",
    "class",
    "const",
    "continue",
    "default",
    "DEFAULT_GTWY",
    "dint",
    "discrete",
    "DNS_ADDRESS_1",
    "do",
    "double",
    "E",
    "else",
    "enum",
    "extends",
    "false",
    "final",
    "finally",
    "float",
    "for",
    "FREE_KBYTE_MAIN",
    "FREE_KBYTE_OPTIONAL",
    "FREE_KBYTE_SECONDARY",
    "goto",
    "HMI",
    "HMI_APPLICATION_CHECKSUM",
    "if",
    "implements",
    "import",
    "instanceof",
    "int",
    "integer",
    "interface",
    "IP_ADDRESS_1",
    "IP_ADDRESS_2",
    "left",
    "long",
    "MAC_ADDRESS_1",
    "MAC_ADDRESS_2",
    "Math",
    "native",
    "new",
    "null",
    "package",
    "PI",
    "private",
    "PROEVIEW",
    "PROJECT_NAME",
    "protected",
    "public",
    "read",
    "real",
    "RecipeControl",
    "return",
    "right",
    "short",
    "Sound",
    "static",
    "STATION_NUMBER",
    "strictfp",
    "string",
    "StringBuffer",
    "structure",
    "SUBNET_MASK",
    "super",
    "switch",
    "synchronized",
    "Sys",
    "TARGET_NAME",
    "TARGET_TYPE",
    "this",
    "throw",
    "throws",
    "top",
    "TOTAL_DRAM_USAGE",
    "transient",
    "true",
    "try",
    "udint",
    "uint",
    "VERSION_NUM",
    "void",
    "volatile",
    "WEBGATE",
    "while",
    "write",
];

/// Returns `true` if `name` matches any Vijeo-Designer 6.3 reserved word (case-insensitive).
pub fn is_reserved_word(name: &str) -> bool {
    RESERVED_WORDS.iter().any(|w| w.eq_ignore_ascii_case(name))
}

/// Validates a Vijeo-Designer 6.3 variable or folder name (supports dotted paths like `Area.Motor_1`).
///
/// Each segment must:
/// - be non-empty,
/// - start with an ASCII letter and contain only ASCII letters, ASCII digits, or `'_'`,
/// - not match any Vijeo-Designer 6.3 reserved word (case-insensitive).
pub fn vijeo_var_name(name: &str) -> VijeoResult<()> {
    if name.trim().is_empty() {
        return Err(VijeoError::invalid("name", "Variable/folder name cannot be empty."));
    }
    if name != name.trim() {
        return Err(VijeoError::invalid(
            "name",
            "Variable/folder name cannot have leading or trailing whitespace.",
        ));
    }
    for seg in name.split('.') {
        if seg.is_empty() {
            return Err(VijeoError::invalid(
                "name",
                format!("Name '{name}' contains an empty path segment."),
            ));
        }
        let mut cs = seg.chars();
        if !cs.next().is_some_and(|c| c.is_ascii_alphabetic())
            || !cs.all(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            return Err(VijeoError::invalid(
                "name",
                format!(
                    "Segment '{seg}' does not follow Vijeo naming convention (Error 2003: must start with ASCII letter and contain only ASCII letters, digits, or '_')."
                ),
            ));
        }
        if is_reserved_word(seg) {
            return Err(VijeoError::invalid(
                "name",
                format!("Segment '{seg}' is a Vijeo-Designer reserved word (Error 2003)."),
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reserved_words_count_and_case_insensitive_lookup() {
        assert_eq!(RESERVED_WORDS.len(), 107);
        assert!(is_reserved_word("int"));
        assert!(is_reserved_word("INT"));
        assert!(is_reserved_word("hmi"));
        assert!(is_reserved_word("while"));
        assert!(is_reserved_word("RecipeControl"));
        assert!(!is_reserved_word("Motor_01"));
    }

    #[test]
    fn vijeo_var_name_accepts_valid_and_rejects_invalid_or_reserved() {
        assert!(vijeo_var_name("Motor_01").is_ok());
        assert!(vijeo_var_name("Area1.Motor_01").is_ok());
        assert!(vijeo_var_name("").is_err());
        assert!(vijeo_var_name("  Motor").is_err());
        assert!(vijeo_var_name("123Bad").is_err());
        assert!(vijeo_var_name("Bad-Name").is_err());
        assert!(vijeo_var_name("Bad Name").is_err());
        assert!(vijeo_var_name("Area..Var").is_err());
        assert!(vijeo_var_name("while").is_err());
        assert!(vijeo_var_name("Area.HMI").is_err());
        assert!(vijeo_var_name("Area.INT").is_err());
    }
}
