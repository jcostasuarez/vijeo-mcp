use std::collections::{HashMap, HashSet};
use std::path::Path;

/// Map of `type_name -> method_name -> list of JVM-like signatures`.
pub type SigTable = HashMap<String, HashMap<String, Vec<String>>>;

/// Map of `type_name -> field_name -> field_type`.
pub type FieldTable = HashMap<String, HashMap<String, String>>;

/// Built-in static/global objects known to Vijeo's ScriptEngine.
pub const BASE_OBJECTS: &[(&str, &str)] = &[
    ("Sys", "LSys"),
    ("Math", "LMath"),
    ("String", "LString"),
    ("Sound", "LSound"),
    ("TextFile", "LTextFile"),
    ("DiagBuffer", "LDiagBuffer"),
    ("Integer", "LInteger"),
    ("Float", "LFloat"),
    ("Double", "LDouble"),
    ("Long", "LLong"),
    ("Short", "LShort"),
    ("Byte", "LByte"),
    ("Boolean", "LBoolean"),
    ("Character", "LCharacter"),
    ("System", "LSystem"),
];

pub const TAG_TYPES: &[&str] = &["LTag.BOOL", "LTag.INTEGER", "LTag.REAL", "LTag.STRING"];

// Signatures from ScriptEngine's internal table (FUN_61720bec) plus CgpTag.class runtime overloads
// (notably write(Z)V, which Vijeo Designer accepts on tags even though it is absent from FUN_61720bec),
// comma-separated as required by GetFuncSignature:
// I int, J long, F float, D double, Z boolean, C char, S short, B byte, LString String, V void.
const TAG_METHODS: &[&str] = &[
    "write=(I)V",
    "write=(Z)V",
    "write=(F)V",
    "write=(LString)V",
    "getIntValue=()I",
    "getFloatValue=()F",
    "getStringValue=()LString",
    "flushToStorage=()Z",
    "toString=()LString",
    "isDataQualityGood=()Z",
    "getIntValues=()I",
    "getFloatValues=()F",
    "getSize=()I",
    "sendData=()V",
    "add=()V",
    "ack=()Z",
    "setLabel=(LString)Z",
    "continueDisplay=(I)Z",
    "trigger=(I)Z",
];

const INT_TAG_METHODS: &[&str] = &[
    "X=(I)Z",
    "XW=(I,Z)V",
    "getMin=()I",
    "getMax=()I",
    "enableScaling=(I,I,I,I)V",
    "setMinMaxValues=(I,I)V",
];

const FLOAT_TAG_METHODS: &[&str] = &[
    "getMin=()F",
    "getMax=()F",
    "enableScaling=(F,F,F,F)V",
    "setMinMaxValues=(F,F)V",
];

const SYS_METHODS: &[&str] = &[
    "createProcess=(LString,LString)I",
    "removeProcess=(I)Z",
    "isPlatform=(I)Z",
    "exitRuntime=()V",
    "setTime=(I,I,I)Z",
    "setDate=(I,I,I)Z",
    "vibrationOn=()V",
    "vibrationOff=()V",
    "systemWindowShow=(Z)V",
    "beep=(Z)V",
    "logout=()V",
    "flushAllDataLogging=()V",
    "dataLoggingFlushAll=()V",
    "clearAllDataLoggingInMemory=()V",
    "getLastFieldRequested=()I",
    "getLastFieldUpdated=()I",
    // ScriptEngine assigns bare system constants method-specific types.
    // Using I accepts Sys.IP_ADDRESS_1 and produces invalid double qualification.
    "getInfoString=(LgetInfoString)LString",
    "getInfoInt=(LgetInfoInt)I",
    "controllerStart=()V",
    "controllerStop=()V",
    "login=(LString,LString)V",
    "validateUser=(LString,LString,LString)V",
    "clearBiometricSwitch=()I",
    "getTemperature=()I",
    "setTargetIPAddress=(LString,LString,LString)Z",
    "setTargetIPAddress=(LString,LString,LString,I)Z",
    "computeMD5byString=(LString)LString",
    "computeMD5byData=(B[)LString",
];

const SYS_FIELDS: &[&str] = &[
    "HMI=I",
    "PROEVIEW=I",
    "WEBGATE=I",
    "IP_ADDRESS_1=I",
    "IP_ADDRESS_2=I",
    "SUBNET_MASK=I",
    "SUBNET_MASK_1=I",
    "SUBNET_MASK_2=I",
    "DEFAULT_GTWY=I",
    "DEFAULT_GTWY_1=I",
    "DEFAULT_GTWY_2=I",
    "MAC_ADDRESS_1=I",
    "MAC_ADDRESS_2=I",
    "DNS_ADDRESS_1=I",
    "DNS_ADDRESS_2=I",
    "BUILD_NUM=I",
    "VERSION_NUM=I",
    "PROJECT_NAME=I",
    "TARGET_NAME=I",
    "TARGET_TYPE=I",
    "TOTAL_DRAM_USAGE=I",
    "FREE_KBYTE_MAIN=I",
    "FREE_KBYTE_SECONDARY=I",
    "FREE_KBYTE_OPTIONAL=I",
    "APPLICATION_BUILD_DATE=I",
    "APPLICATION_BUILD_TIME=I",
    "HMI_APPLICATION_CHECKSUM=I",
    "STATION_NUMBER=I",
    "DRAM=I",
    "MAIN=I",
    "SECONDARY=I",
    "OPTIONAL=I",
];

const MATH_FIELDS: &[&str] = &["PI=D", "E=D"];

const POPUP_WINDOW_METHODS: &[&str] = &[
    "open=()Z",
    "open=(Z)I",
    "open=(I,I)Z",
    "close=()V",
    "show=()V",
    "move=(I,I)Z",
    "moveOffset=(I,I)Z",
    "getStatus=()I",
    "changePanel=(I)Z",
    "getPanelID=()I",
    "previousPanel=()V",
];

const SOUND_METHODS: &[&str] = &["play=(LString)Z", "loop=(LString,I)Z", "stop=()V"];

const ALARM_GROUP_METHODS: &[&str] = &[
    "ackAll=(I)I",
    "ackAll=()I",
    "getCurrent=()I",
    "getSum=()I",
    "clearSum=()V",
];

const ALARM_METHODS: &[&str] = &[
    "ackAll=(I)I",
    "ackAll=()I",
    "getCurrent=()I",
    "getSum=()I",
    "clearSum=()V",
    "ack=()Z",
    "clear=(I)Z",
    "clearAll=(I)I",
    "nextScreen=()Z",
    "pageUp=()Z",
    "pageDown=()Z",
    "cursorUp=(I)I",
    "cursorDown=(I)I",
    "cursorOn=()V",
    "cursorOff=()V",
    "moveTop=(I)I",
    "moveBottom=(I)I",
    "showSubDisplay=()I",
    "delete=(I)I",
    "deleteAll=(I,I)I",
    "jumpTo=(I)V",
    "setFrame=(I)V",
];

const RECIPE_METHODS: &[&str] = &[
    "sendRecipe=(I)Z",
    "sendRecipe=()Z",
    "getRecipe=(I)Z",
    "saveRecipe=(I)Z",
    "deleteRecipe=(I)Z",
    "selectRecipe=(I)Z",
    "getCurrentRecipeID=()I",
    "getLastError=()I",
    "isBusy=()Z",
    "open=()Z",
    "close=()V",
];

const TEXT_FILE_METHODS: &[&str] = &[
    "TextFile=()V",
    "TextFile=(LString)V",
    "open=(LString)I",
    "open=(LString,I)I",
    "close=()I",
    "readLn=()LString",
    "read=(I)LString",
    "read=()LString",
    "write=(LString)I",
    "writeLn=(LString)I",
    "eof=()Z",
    "exists=(LString)Z",
    "delete=(LString)Z",
    "getLength=()I",
    "seek=(I)I",
];

const TEXT_FILE_FIELDS: &[&str] = &[
    "FILE_OPEN_SUCCESS=I",
    "FILE_NOT_FOUND=I",
    "FILE_OTHER_FILE_OPEN=I",
    "FILE_CANNOT_OPEN=I",
    "FILE_CLOSE_SUCCESS=I",
    "FILE_NOT_OPEN=I",
    "FILE_CANNOT_CLOSE=I",
];

const PANEL_METHODS: &[&str] = &[
    "getArea=()V",
    "getRepeatCount=()I",
    "getTag=()V",
    "intersects=()Z",
    "containPoint=(I,I)Z",
    "onPointerPress=()V",
    "onVariableChange=()V",
    "onPointerRelease=()V",
];

const PANEL_FIELDS: &[&str] = &["left=I", "top=I", "right=I", "bottom=I"];

const PROTOCOL_METHODS: &[&str] = &[
    "openConfig=()V",
    "commitConfig=()V",
    "getStringProperty=(LString)LString",
    "getProperty=(LString)I[",
    "setProperty=(LString,I[)B",
];

const VIDEO_METHODS: &[&str] = &[
    "toggleVideoInput=()V",
    "stop=()V",
    "play=()V",
    "pause=()V",
    "record=()V",
    "fastForward=()V",
    "rewind=()V",
    "snapshot=()V",
];

const DIAG_BUFFER_METHODS: &[&str] = &[
    "addMessage=(S)V",
    "getStatusWords=()V",
    "getDfbName=()LString",
    "decodeStatusWords=()V",
];

const INTEGER_METHODS: &[&str] = &[
    "parseInt=(LString)I",
    "parseInt=(LString,I)I",
    "toString=(I)LString",
    "toString=(I,I)LString",
    "toHexString=(I)LString",
    "toBinaryString=(I)LString",
    "toOctalString=(I)LString",
    "valueOf=(LString)I",
    "valueOf=(I)I",
];
const INTEGER_FIELDS: &[&str] = &["MAX_VALUE=I", "MIN_VALUE=I"];

const FLOAT_METHODS: &[&str] = &[
    "parseFloat=(LString)F",
    "toString=(F)LString",
    "isNaN=(F)Z",
    "isInfinite=(F)Z",
    "floatToIntBits=(F)I",
    "intBitsToFloat=(I)F",
];
const FLOAT_FIELDS: &[&str] = &["MAX_VALUE=F", "MIN_VALUE=F", "NaN=F"];

const DOUBLE_METHODS: &[&str] = &[
    "parseDouble=(LString)D",
    "toString=(D)LString",
    "isNaN=(D)Z",
    "isInfinite=(D)Z",
    "doubleToLongBits=(D)J",
    "longBitsToDouble=(J)D",
];
const DOUBLE_FIELDS: &[&str] = &["MAX_VALUE=D", "MIN_VALUE=D", "NaN=D"];

const LONG_METHODS: &[&str] = &[
    "parseLong=(LString)J",
    "parseLong=(LString,I)J",
    "toString=(J)LString",
    "toHexString=(J)LString",
];
const LONG_FIELDS: &[&str] = &["MAX_VALUE=J", "MIN_VALUE=J"];

const SHORT_METHODS: &[&str] = &["parseShort=(LString)S", "toString=(S)LString"];
const SHORT_FIELDS: &[&str] = &["MAX_VALUE=S", "MIN_VALUE=S"];

const BYTE_METHODS: &[&str] = &["parseByte=(LString)B", "toString=(B)LString"];
const BYTE_FIELDS: &[&str] = &["MAX_VALUE=B", "MIN_VALUE=B"];

const BOOLEAN_METHODS: &[&str] = &["parseBoolean=(LString)Z", "toString=(Z)LString"];
const BOOLEAN_FIELDS: &[&str] = &["TRUE=Z", "FALSE=Z"];

const CHARACTER_METHODS: &[&str] = &[
    "isDigit=(C)Z",
    "isLetter=(C)Z",
    "isLetterOrDigit=(C)Z",
    "isWhitespace=(C)Z",
    "isUpperCase=(C)Z",
    "isLowerCase=(C)Z",
    "toUpperCase=(C)C",
    "toLowerCase=(C)C",
    "toString=(C)LString",
];

const SYSTEM_METHODS: &[&str] = &[
    "currentTimeMillis=()J",
    "gc=()V",
    "exit=(I)V",
    "arraycopy=(LObject,I,LObject,I,I)V",
    "arraycopy=(I[,I,I[,I,I)V",
    "arraycopy=(B[,I,B[,I,I)V",
    "arraycopy=(F[,I,F[,I,I)V",
    "arraycopy=(LString[,I,LString[,I,I)V",
];

// Java String and StringBuffer: ScriptEngine's internal table only lists names with "()V".
const STRING_METHODS: &[&str] = &[
    "String=()V",
    "String=(LString)V",
    "length=()I",
    "charAt=(I)C",
    "indexOf=(I)I",
    "indexOf=(LString)I",
    "indexOf=(I,I)I",
    "indexOf=(LString,I)I",
    "lastIndexOf=(I)I",
    "lastIndexOf=(LString)I",
    "lastIndexOf=(I,I)I",
    "lastIndexOf=(LString,I)I",
    "substring=(I)LString",
    "substring=(I,I)LString",
    "equals=(LString)Z",
    "equalsIgnoreCase=(LString)Z",
    "startsWith=(LString)Z",
    "startsWith=(LString,I)Z",
    "endsWith=(LString)Z",
    "compareTo=(LString)I",
    "concat=(LString)LString",
    "replace=(C,C)LString",
    "toUpperCase=()LString",
    "toLowerCase=()LString",
    "trim=()LString",
    "toString=()LString",
    "hashCode=()I",
    "intern=()LString",
    "regionMatches=(I,LString,I,I)Z",
    "regionMatches=(Z,I,LString,I,I)Z",
    "valueOf=(I)LString",
    "valueOf=(J)LString",
    "valueOf=(F)LString",
    "valueOf=(D)LString",
    "valueOf=(Z)LString",
    "valueOf=(C)LString",
];

const STRING_BUFFER_METHODS: &[&str] = &[
    "StringBuffer=()V",
    "StringBuffer=(I)V",
    "StringBuffer=(LString)V",
    "append=(LString)LStringBuffer",
    "append=(I)LStringBuffer",
    "append=(J)LStringBuffer",
    "append=(F)LStringBuffer",
    "append=(D)LStringBuffer",
    "append=(Z)LStringBuffer",
    "append=(C)LStringBuffer",
    "insert=(I,LString)LStringBuffer",
    "insert=(I,I)LStringBuffer",
    "insert=(I,J)LStringBuffer",
    "insert=(I,F)LStringBuffer",
    "insert=(I,D)LStringBuffer",
    "insert=(I,Z)LStringBuffer",
    "insert=(I,C)LStringBuffer",
    "length=()I",
    "capacity=()I",
    "ensureCapacity=(I)V",
    "setLength=(I)V",
    "setCharAt=(I,C)V",
    "charAt=(I)C",
    "reverse=()LStringBuffer",
    "toString=()LString",
];

/// Static method and field tables shared across all compilation batches.
pub struct ApiTables {
    pub sigs: SigTable,
    pub fields: FieldTable,
}

impl ApiTables {
    pub fn build(math_xml: Option<&Path>) -> Self {
        let mut sigs = SigTable::new();
        let mut fields = FieldTable::new();

        for t in ["LTag.BOOL", "LTag.INTEGER", "LTag.REAL", "LTag.STRING", "LBaseTag"] {
            add_all_sigs(&mut sigs, t, TAG_METHODS);
        }
        add_all_sigs(&mut sigs, "LTag.BOOL", INT_TAG_METHODS);
        add_all_sigs(&mut sigs, "LTag.INTEGER", INT_TAG_METHODS);
        add_all_sigs(&mut sigs, "LTag.REAL", FLOAT_TAG_METHODS);
        add_all_sigs(&mut sigs, "LSys", SYS_METHODS);
        add_all_sigs(&mut sigs, "LPopupWindow", POPUP_WINDOW_METHODS);
        add_all_sigs(&mut sigs, "LSound", SOUND_METHODS);
        add_all_sigs(&mut sigs, "LAlarmGroup", ALARM_GROUP_METHODS);
        add_all_sigs(&mut sigs, "LAlarm", ALARM_METHODS);
        add_all_sigs(&mut sigs, "LRecipe", RECIPE_METHODS);
        add_all_sigs(&mut sigs, "LTextFile", TEXT_FILE_METHODS);
        add_all_sigs(&mut sigs, "LPanel", PANEL_METHODS);
        add_all_sigs(&mut sigs, "LProtocol", PROTOCOL_METHODS);
        add_all_sigs(&mut sigs, "LVideo", VIDEO_METHODS);
        add_all_sigs(&mut sigs, "LDiagBuffer", DIAG_BUFFER_METHODS);
        add_all_sigs(&mut sigs, "LInteger", INTEGER_METHODS);
        add_all_sigs(&mut sigs, "LFloat", FLOAT_METHODS);
        add_all_sigs(&mut sigs, "LDouble", DOUBLE_METHODS);
        add_all_sigs(&mut sigs, "LLong", LONG_METHODS);
        add_all_sigs(&mut sigs, "LShort", SHORT_METHODS);
        add_all_sigs(&mut sigs, "LByte", BYTE_METHODS);
        add_all_sigs(&mut sigs, "LBoolean", BOOLEAN_METHODS);
        add_all_sigs(&mut sigs, "LCharacter", CHARACTER_METHODS);
        add_all_sigs(&mut sigs, "LSystem", SYSTEM_METHODS);
        add_all_sigs(&mut sigs, "LString", STRING_METHODS);
        add_all_sigs(&mut sigs, "LStringBuffer", STRING_BUFFER_METHODS);

        add_all_fields(&mut fields, "LSys", SYS_FIELDS);
        add_all_fields(&mut fields, "LMath", MATH_FIELDS);
        add_all_fields(&mut fields, "LTextFile", TEXT_FILE_FIELDS);
        add_all_fields(&mut fields, "LPanel", PANEL_FIELDS);
        add_all_fields(&mut fields, "LInteger", INTEGER_FIELDS);
        add_all_fields(&mut fields, "LFloat", FLOAT_FIELDS);
        add_all_fields(&mut fields, "LDouble", DOUBLE_FIELDS);
        add_all_fields(&mut fields, "LLong", LONG_FIELDS);
        add_all_fields(&mut fields, "LShort", SHORT_FIELDS);
        add_all_fields(&mut fields, "LByte", BYTE_FIELDS);
        add_all_fields(&mut fields, "LBoolean", BOOLEAN_FIELDS);

        if let Some(path) = math_xml {
            if let Some(xml) = read_xml_text(path) {
                add_math_xml(&mut sigs, &mut fields, &xml);
            }
        }

        Self { sigs, fields }
    }
}

/// Per-batch symbol table (variables, folders, and typed objects).
pub struct BatchSymbols {
    pub tags: HashMap<String, String>,
    pub folders: HashSet<String>,
    pub objects: HashMap<String, String>,
}

impl BatchSymbols {
    pub fn new() -> Self {
        let objects = BASE_OBJECTS
            .iter()
            .map(|&(k, v)| (k.to_owned(), v.to_owned()))
            .collect();
        Self {
            tags: HashMap::new(),
            folders: HashSet::new(),
            objects,
        }
    }

    pub fn add_tag(&mut self, name: &str, ty: &str) {
        let mapped = if ty == "BaseTag" {
            "LBaseTag".to_owned()
        } else {
            format!("LTag.{ty}")
        };
        self.tags.insert(name.to_owned(), mapped);
        let mut start = 0;
        while let Some(rel) = name[start..].find('.') {
            let idx = start + rel;
            if idx > 0 {
                self.folders.insert(name[..idx].to_owned());
            }
            start = idx + 1;
        }
    }

    pub fn add_object(&mut self, name: &str, ty: &str) {
        if !name.is_empty() && !ty.is_empty() {
            self.objects.insert(name.to_owned(), ty.to_owned());
        }
    }
}

fn add_sig(sigs: &mut SigTable, ty: &str, method: &str, sig: String) {
    let list = sigs
        .entry(ty.to_owned())
        .or_default()
        .entry(method.to_owned())
        .or_default();
    if !list.contains(&sig) {
        list.push(sig);
    }
}

fn add_all_sigs(sigs: &mut SigTable, ty: &str, entries: &[&str]) {
    for entry in entries {
        if let Some((method, sig)) = entry.split_once('=') {
            add_sig(sigs, ty, method, sig.to_owned());
        }
    }
}

fn add_all_fields(fields: &mut FieldTable, ty: &str, entries: &[&str]) {
    let map = fields.entry(ty.to_owned()).or_default();
    for entry in entries {
        if let Some((field, fty)) = entry.split_once('=') {
            map.insert(field.to_owned(), fty.to_owned());
        }
    }
}

fn xml_type_code(ty: &str) -> &'static str {
    match ty {
        "Int" | "SysInfoInt" | "SysInfoString" => "I",
        "Long" => "J",
        "Float" => "F",
        "Double" => "D",
        "Boolean" => "Z",
        "String" => "LString",
        "Void" => "V",
        _ => "I",
    }
}

/// Reads an XML file supporting UTF-16LE BOM (used by Vijeo's `MathMethodDefine.xml`),
/// UTF-16BE BOM, and UTF-8 (with or without BOM).
fn read_xml_text(path: &Path) -> Option<String> {
    if !path.is_file() {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    decode_xml_bytes(&bytes)
}

fn decode_xml_bytes(bytes: &[u8]) -> Option<String> {
    if bytes.starts_with(&[0xFF, 0xFE]) {
        let units: Vec<u16> = bytes[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&c| u16::from_le_bytes(c))
            .collect();
        return Some(String::from_utf16_lossy(&units));
    }
    if bytes.starts_with(&[0xFE, 0xFF]) {
        let units: Vec<u16> = bytes[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&c| u16::from_be_bytes(c))
            .collect();
        return Some(String::from_utf16_lossy(&units));
    }
    let slice = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    Some(String::from_utf8_lossy(slice).into_owned())
}

pub fn add_math_xml(sigs: &mut SigTable, fields: &mut FieldTable, xml: &str) {
    let xml = xml.trim_start_matches('\u{feff}');
    let Ok(doc) = roxmltree::Document::parse(xml) else {
        return;
    };
    for node in doc.descendants().filter(|n| n.is_element()) {
        let holder_type = if node.has_tag_name("GlobalMethods") {
            Some("")
        } else if node.has_tag_name("ClassDefine") && node.attribute("ClassName") == Some("Math") {
            Some("LMath")
        } else {
            None
        };
        if let Some(ty) = holder_type {
            for methods in node.children().filter(|c| c.has_tag_name("Methods")) {
                for m in methods.children().filter(|c| c.has_tag_name("Method")) {
                    let mname = m.attribute("MethodName").unwrap_or("");
                    for overloads in m.children().filter(|c| c.has_tag_name("Overloads")) {
                        for o in overloads.children().filter(|c| c.has_tag_name("Overload")) {
                            let mut ps = Vec::new();
                            for params in o.children().filter(|c| c.has_tag_name("Parameters")) {
                                for p in params.children().filter(|c| c.has_tag_name("Parameter")) {
                                    let pty = p.attribute("Type").unwrap_or("");
                                    if pty != "Void" {
                                        ps.push(xml_type_code(pty));
                                    }
                                }
                            }
                            let ret = xml_type_code(o.attribute("ReturnType").unwrap_or(""));
                            let sig = format!("({}){ret}", ps.join(","));
                            add_sig(sigs, ty, mname, sig);
                        }
                    }
                }
            }
        }
        if node.has_tag_name("ConstantDefines") {
            let sys_fields = fields.entry("LSys".to_owned()).or_default();
            for c in node.children().filter(|c| c.has_tag_name("ConstantDefine")) {
                if let Some(name) = c.attribute("Name").filter(|s| !s.is_empty()) {
                    sys_fields.insert(name.to_owned(), "I".to_owned());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_base_tables_and_math_xml() {
        let xml = r#"
<ClassDefines>
  <GlobalMethods RuntimeClassName="Math">
    <Methods>
      <Method MethodName="abs">
        <Overloads>
          <Overload ReturnType="Int">
            <Parameters><Parameter Type="Int" Name="v"/></Parameters>
          </Overload>
          <Overload ReturnType="Double">
            <Parameters><Parameter Type="Double" Name="v"/></Parameters>
          </Overload>
        </Overloads>
      </Method>
    </Methods>
  </GlobalMethods>
  <ClassDefine ClassName="Math">
    <Methods>
      <Method MethodName="sqrt">
        <Overloads>
          <Overload ReturnType="Double">
            <Parameters><Parameter Type="Double" Name="x"/></Parameters>
          </Overload>
        </Overloads>
      </Method>
    </Methods>
  </ClassDefine>
  <ConstantDefines>
    <ConstantDefine Name="CUSTOM_SYS_CONST" Type="SysInfoInt"/>
  </ConstantDefines>
</ClassDefines>
"#;
        let mut tables = ApiTables::build(None);
        add_math_xml(&mut tables.sigs, &mut tables.fields, xml);

        assert_eq!(
            tables.sigs.get("").and_then(|m| m.get("abs")).map(Vec::as_slice),
            Some(&["(I)I".to_owned(), "(D)D".to_owned()][..])
        );
        assert_eq!(
            tables.sigs.get("LMath").and_then(|m| m.get("sqrt")).map(Vec::as_slice),
            Some(&["(D)D".to_owned()][..])
        );
        assert_eq!(
            tables.fields.get("LSys").and_then(|m| m.get("CUSTOM_SYS_CONST")).map(String::as_str),
            Some("I")
        );
        assert_eq!(
            tables.fields.get("LMath").and_then(|m| m.get("PI")).map(String::as_str),
            Some("D")
        );
    }

    #[test]
    fn batch_symbols_register_tags_and_folders() {
        let mut syms = BatchSymbols::new();
        syms.add_tag("MyController.DateAndTime.iGetRTCHour", "INTEGER");
        syms.add_tag("Pump", "BaseTag");
        syms.add_object("Popup1", "LPopupWindow");

        assert_eq!(syms.tags.get("MyController.DateAndTime.iGetRTCHour").map(String::as_str), Some("LTag.INTEGER"));
        assert_eq!(syms.tags.get("Pump").map(String::as_str), Some("LBaseTag"));
        assert!(syms.folders.contains("MyController"));
        assert!(syms.folders.contains("MyController.DateAndTime"));
        assert_eq!(syms.objects.get("Sys").map(String::as_str), Some("LSys"));
        assert_eq!(syms.objects.get("Popup1").map(String::as_str), Some("LPopupWindow"));
    }

    #[test]
    fn tag_write_includes_boolean_overload() {
        let tables = ApiTables::build(None);
        for ty in ["LTag.BOOL", "LTag.INTEGER", "LTag.REAL", "LTag.STRING", "LBaseTag"] {
            let sigs = tables
                .sigs
                .get(ty)
                .and_then(|m| m.get("write"))
                .unwrap_or_else(|| panic!("missing write sigs for {ty}"));
            assert!(sigs.iter().any(|s| s == "(Z)V"), "{ty} missing write=(Z)V: {sigs:?}");
            assert!(sigs.iter().any(|s| s == "(I)V"), "{ty} missing write=(I)V: {sigs:?}");
            assert!(sigs.iter().any(|s| s == "(F)V"), "{ty} missing write=(F)V: {sigs:?}");
            assert!(sigs.iter().any(|s| s == "(LString)V"), "{ty} missing write=(LString)V: {sigs:?}");
        }
    }
}
