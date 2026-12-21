# Vijeo-Designer `.vdz` / `.SwxCF` Binary Format Specification

This document describes the complete binary structure of Schneider Electric **Vijeo-Designer** project files (`.vdz` archives and their embedded `.SwxCF` OLE Compound Files), covering both **Vijeo-Designer 6.2 SP9** and **Vijeo-Designer 6.3**.

Every layout documented below has been verified byte-for-byte against official Vijeo-Designer binaries and lossless roundtrip tests in [`crates/vijeo-vdz`](crates/vijeo-vdz).

---

## 1. Outer `.vdz` Archive Container

A `.vdz` file is a standard ZIP archive containing:

```text
<ProjectName>.SwxCF            # OLE2 / Compound File Binary (CFB) containing the entire project
DataFilesBackup/
  T_<N>/                       # Per-target auxiliary files (e.g. splash screens, images, recipes)
SymbolTables/                  # Optional external PLC symbol tables
```

- The project name is determined solely by the root `<ProjectName>.SwxCF` entry name.
- Target storage `Target N` maps to `DataFilesBackup/T_<N>/`.

---

## 2. Primitive Wire Encodings

All multi-byte integers and IEEE-754 floats (`f32`, `f64`) are **little-endian**.

| Primitive | Wire Layout | Notes |
|---|---|---|
| `BSTR` (`IStream` / `CComBSTR`) | `u32 byte_len \| [u16; chars] \| u16 0x0000` | `byte_len` includes the trailing UTF-16 NUL (`02 00 00 00 00 00` for `""`; `00 00 00 00` for a null `BSTR`). |
| `CString` (`MFC CArchive`) | `FF FE FF \| len \| [u16; len]` (no NUL) | `len` is `u8` (`0..=0xFE`); `0xFF` escapes to `u16`; `0xFF FF FF` escapes to `u32`. |
| `TagDB String` (`ty=0x04`/`0x17`) | `u32 char_count \| [u16; char_count]` | Character count (not byte count), no NUL terminator. |
| `GUID` (raw 16 B) | `u32 d1 \| u16 d2 \| u16 d3 \| [u8; 8] d4` | Standard Windows mixed-endian `GUID`. |
| `COLORREF` | `u32 0x00BBGGRR` | Windows GDI RGB (`0x007B08FF` is Vijeo's default transparent chroma key). |
| `END_MARK` | `u32 0x1CED50DA` (`DA 50 ED 1C`) | Standard Vijeo record/stream sentinel. |
| Stream slack byte | Optional trailing `u8` after `END_MARK` | Many Vijeo writers call `IStream::SetSize(pos + 1)`, leaving 1 trailing byte (often `0x00`, occasionally an uninitialized stack byte). Always preserve losslessly. |
| `time64_t` | `u64` seconds since 1970-01-01 UTC | Used in `/Version` (preceded by MFC `CTime` tag `0x8000000A`) and `/RevisionHistory`. |
| OLE `DATE` | `f64` days since 1899-12-30 | Used in `/Targets/Target N/Document`. |

---

## 3. `.SwxCF` OLE Compound File Tree (All 52 Stream Families)

```text
/
├── Version                                      # ProjectVersion (68 B)
├── Document                                     # ProjectDocument (80+ B)
├── CommonSecurity                               # CommonSecurity (7 B)
├── RevisionHistory                              # RevisionHistory (18+ B)
├── Services/
│   ├── TagDatabase                              # Variables, types, alarm/logging/scan groups, folders
│   ├── NameServer                               # Hierarchical ID <-> Name registry (V6+)
│   └── TISNameServer/NameService                # Legacy V4/V5 name server (upgraded projects)
└── Targets/
    ├── Document                                 # TargetsDocument (8 B)
    └── Target <N>/
        ├── Document                             # TargetDocument (~554 B: GUID, components, CLSIDs)
        ├── PrimaryTarget/
        │   ├── Document                         # Target hardware model, IP/Ethernet, runtime settings (MFC CArchive)
        │   ├── ScreenCaptureStream              # ScreenCaptureStream (3..96+ B)
        │   └── VideoTabInfoStream               # VideoTabInfoStream (34 B, 3 × CVideoTabInfo)
        ├── Component 1/                         # HMI Component ({341A6FC6-B651-4609-A01D-DEC4D555B6C1})
        │   ├── Document / Version / Status
        │   ├── ExpressionManager                # ExpressionManagerStream (6 B)
        │   ├── ActionsManagerStorage/ActionsManagerStream
        │   ├── ApplicationScripts/
        │   │   ├── Version                      # VersionTag (4 B, e.g. 0x03EC = 1004)
        │   │   ├── ScriptEditorProperties       # ScriptEditorProperties (46 B)
        │   │   └── <ScriptName>                 # JavaScript source + metadata
        │   ├── AlarmGroupManagerStorage/...     # Alarm group runtime settings
        │   ├── DataLoggingStorage/DataLoggingStream
        │   ├── DefinitionObjManagerStorage/DefinitionObjManagerStream
        │   ├── FunctionKeyManagerStorage/FunctionKeyManagerStream
        │   ├── IlluminatedSwitchStorage/IlluminatedSwitchStream
        │   ├── LangManager/LangManagerData      # Multi-language string table
        │   ├── RecipeManagerStorage/...         # Recipe groups & ingredients
        │   ├── ResourceManagerStorage/
        │   │   ├── ResourceManagerStream        # Color/Image/Text/Font libraries
        │   │   └── BitmapManagerData            # Managed bitmap table + free IDs
        │   ├── SecurityManagerStorage/...       # Users & security groups
        │   ├── WindowList/
        │   │   ├── Version                      # VersionTag (4 B, e.g. 12)
        │   │   ├── BasePanelsList/              # Base panels + nested Folder<K>/
        │   │   │   ├── WindowEditorProperties
        │   │   │   ├── FolderList / WindowList
        │   │   │   ├── JpegThumbnails           # JpegThumbnails (7..55+ B)
        │   │   │   └── Panel<K>/
        │   │   │       ├── Version              # VersionTag (4 B, e.g. 14)
        │   │   │       ├── WindowObject         # Panel ID, name, dimensions, colors, security
        │   │   │       ├── GraphicalObject      # Scene graph of screen widgets
        │   │   │       ├── ActionsManagerStorage/ActionsManagerStream
        │   │   │       └── ScriptList           # Optional panel script links
        │   │   └── MasterPanelsNodeStorage/     # Master panels (same panel layout)
        │   └── PopupWindowList/
        │       ├── PopupWindows                 # Popup window directory
        │       └── UniqueName<K>/
        │           ├── Version / PageListProperties / JpegThumbnails
        │           └── Panel<M>/...             # Popup panels
        └── Component 2/                         # I/O Manager ({9611E548-5657-4C32-8032-6BDEDF037C82})
            ├── Status                           # ComponentStatus (4 or 6 B)
            ├── DriverList                       # Length-prefixed UTF-16 driver names
            └── Driver<K>/
                ├── DriverConfig                 # u32 ver | u32 bytes | UTF-16 config XML/params
                ├── ProtocolList                 # Equipment names
                └── Equipment<J>/ProtocolConfig  # PLC IP / COM port / station config
```

---

## 4. Container Metadata & Auxiliary Streams (`crates/vijeo-vdz/src/metadata.rs`)

### `/Version` (68 bytes)
```text
u32      stream_version       // 4
[u32; 4] created_version      // [major, minor, sp, build]
[u32; 4] saved_version        // [major, minor, sp, build]
u32      save_count
u32      format_version       // 2
u32      created_time_tag     // 0x8000000A (MFC CTime)
u64      created_unix         // UNIX timestamp (seconds)
u32      modified_time_tag    // 0x8000000A
u64      modified_unix        // UNIX timestamp (seconds)
```

### `/Document` (80+ bytes)
```text
[u8; 16] project_guid
u32      flags                // 0
u32      revision_counter
u32      metric_a             // typically 2 * metric_b
u32      metric_b
u32      reserved             // 0
u32      root_container_id
CString  description
CString  author
CString  company
CString  comments
u32      security_mode
i32      active_target_index  // -1 or 0-based index
u32      reserved2
f32      scale_float          // 1.0
u32      extra_count
extra_count × [u32; 3]
u32      trailing_flag        // 1
```

### `/CommonSecurity` (7 bytes)
```text
u8   version                  // 2
u8   enabled                  // 0 = disabled, 1 = enabled
u32  END_MARK                 // 0x1CED50DA
u8   slack
```

### `/RevisionHistory` (18+ bytes)
```text
u32  version                  // 3
u32  count
if count == 0:
  [u8; 5] empty_pad           // 00 00 00 00 00
else:
  count × {
    u32  flags
    u32  reserved
    u8   kind
    u64  timestamp_unix
    BSTR comment
  }
u32  END_MARK                 // 0x1CED50DA
u8   slack
```

### `/Targets/Document` (8 bytes) & `/Targets/Target N/Document` (~554 bytes)
- `/Targets/Document`: `u32 version (1) | u32 target_count`.
- `/Targets/Target N/Document`:
  ```text
  u32      version (0x2715 = 10005) | u32 flags (1) | [u8; 16] target_guid
  u32      name_id | u32 container_id | u32 reserved (0) | f64 timestamp_ole
  u32      primary_count | primary_count × (CString clsid, CString display_name)
  u32      comp_type_count | comp_type_count × (CString clsid, CString name)
  u32      reserved2 (0)
  u32      comp_inst_count | comp_inst_count × (CString name, CString clsid, u32 res, u32 ver, u32 comp_idx)
  u32      trailing (0)
  ```

### Auxiliary Target / Component Streams
- **`Component M/Status`** (4 or 6 B): `u32 status | [u16 extra]`.
- **`ExpressionManager`** (6 B): `u32 version (2000 = 0x07D0) | u8 flags | u8 slack`.
- **`DefinitionObjManagerStream`** (10+ B, `HMIManagers.dll::CDefinitionObjManager::Save`):
  `u8 version (1) | u32 count | count × u32 def_panel_id | u32 END_MARK | u8 slack`.
- **`ScreenCaptureStream`** (3..96+ B, `TaylorWBCOM.dll`):
  `u8 version (2) | u8 enabled | [if enabled: 3×u32, i32 font_h, u32 font_w, BSTR font_name, 3×u32, u8, i32 font_h2, u32 align, BSTR header_template, [u8; 8] tail_flags] | u8 slack`.
- **`VideoTabInfoStream`** (34 B, `TaylorWBCOM.dll::CVideoTabInfo::Save`):
  `3 × { u8 ver(1), u8 flags, u16 options, [if flags&2: u8 date_fmt], [if flags&1: u8 num_opt], u8 num_files, u8 compression, f32 record_buffer_sec } | u16 format_flag | u8 trailing | u8 slack`.
- **`JpegThumbnails`** (7..55+ B, `EditorDocument.dll`):
  `u16 version (2) | u32 count | count × BSTR | u8 slack`.
- **`ScriptEditorProperties`** (46 B, `HMIManagers.dll`):
  `u32 version | u32 editor_flags | u32 tab_size | [u8; 16] editor_guid | u8 color_mode | u8 syntax_flags | [u8; 16] reserved`.
- **`/Services/TISNameServer/NameService`** (legacy V4/V5 `NameService.dll::CNameServer::LoadOldVersion`):
  `u32 ver | u32 next_id | u32 entry_count | entries × (u32 ver, BSTR name, u32 id, u32 kind, u32 parent_id) | u32 bag_count | bags × (u32 ver, BSTR name, u32 id, u32 kind, u32 mcount, mcount × u32, u32 extra_len, [u8; extra_len], [ver>=2: u8 flag]) | u32 cbag_count | cbags × (u32 ver, BSTR name, u32 id, u32 kind, u32 mcount, mcount × u32, u32 container_type, [ver>=2: u32 scount, scount × u32], u32 extra_len, [u8; extra_len], [ver>=3: u32 flag]) | u32 trailing_len | [u8; trailing_len] | [slack]`.

---

## 5. `Services/TagDatabase` & `Services/NameServer` (`crates/vijeo-vdz/src/tagdb/`)

### TagDatabase Outer Envelope
```text
u32  8                          // outer stream format version
u32  payload_len                // == stream.len() - 9
block 4000 (EF×4)               // Database root
  block 4002 (EF×4)             // Data type table: u32 count | count × block 4003 (structures/arrays)
  block 4004 (EF×4)             // Default variable template
  u32 var_count | var_count × (u32 id | block 4005 (EF×4) | props | secondary_props | u32 nchildren | children | MARK)
  MARK | u32 next_var_id | MARK | MARK
  block 4009 (EF×4)             // Post-variable metadata
  block 4010 (EF×4)             // Group tables (AlarmGroups, LoggingGroups, ScanGroups)
  block 4011 (EF×4)             // Folder table: u32 last_id | u32 count | count × block 4012
MARK | u8 slack
```

### Property Table (`n × (u32 id, u32 ty, value)`)

Wire `PropertyDataType` tags (`DDTTagDatabase::PropertyDataType`, 1-based):

| `ty` | C++ Type (`DDTTagDatabase.dll`) | Wire Encoding |
|---:|---|---|
| `0x00` | `None` | 0 bytes |
| `0x01` | `unsigned int` | `u32` (4 B) |
| `0x02` | `bool` | `u8` (1 B) |
| `0x03` | `int` | `i32` (4 B) |
| `0x04` | `CStringW` | `u32 chars \| [u16; chars]` |
| `0x05` | `double` | `f64` (8 B) |
| `0x06` | `unsigned long` | `u32` (4 B) |
| `0x07` | `TagSource` | `u32` (4 B) |
| `0x08` | `TagSharing` | `u32` (4 B) |
| `0x09` | `TagAlarmSoundPlayMode` | `u32` (4 B) |
| `0x0A` | `TagAlarmType` | `u32` (4 B) |
| `0x0B` | `TagAlarmVibrationPattern` | `u32` (4 B) |
| `0x0C` | `TagAlarmTriggerCondition` | `u32` (4 B) |
| `0x0E` | `TagDataFormat` | `u32` (4 B) |
| `0x0F` | `TagSigned` | `u32` (4 B) |
| `0x10` | `TagDataLength` | `u32` (4 B) |
| `0x11` | `EditorManagedTagType` | `u32` (4 B) |
| `0x12` | `CFuncKeyArrayWrapper` | `u32 count \| count × (u32 key, u32 blob_len, CFuncKey)` |
| `0x13` | `CGlobalTagReference` | `u32 target_id \| u32 tag_id \| u32 member_id` (12 B) |
| `0x14` | `AlarmGroupId` (`unsigned int`) | `u32` (4 B) |
| `0x15` | `GroupOrParentId` (`unsigned long`) | `u32` (4 B) |
| `0x16` | `CLanguageDataWrapper` | embedded language data |
| `0x17` | `CVariableReferenceWrapper` (string) | `u32 chars \| [u16; chars]` |
| `0x18` | `CVariableReferenceWrapper` (id) | `u32` (4 B) |

### `ty = 0x12` (`CFuncKeyArrayWrapper` — Alarm Actions)
Each `(u32 key, u32 blob_len, blob)` contains a `CFuncKey::Save` record (`DDTTagDatabase.dll` `0x101520b0`):
```text
u16  version                    // 6
u32  id                         // e.g. 0x70 (VK_F1)
BSTR name                       // e.g. "F1"
[if version > 4]:
  u8   enable_interlock
  BSTR interlock_raw
u32  buzzer_on_touch
u32  func_count
func_count × (u32 func_type, CTouchFunction)
```
Every `CTouchFunction` starts with `SaveCommon`:
`u16 ver | u32 id | BSTR name | BSTR desc | CCondition (u16 ver, BSTR name, BSTR expr, 4×u32, u16 sub_type, [if 0: u16 n, n×u32])`, followed by subclass fields:
- `0` (`CTFBit`): `u16 op | BSTR target`
- `1` (`CTFWord`): `u16 op | BSTR dest | BSTR src | BSTR extra`
- `2` (`CTFScript`): `u16 mode | embedded script payload`
- `3` (`CTFSpecial`): `4×u16 | 3×BSTR | u16 | BSTR`
- `4` (`CTFPopup`): `u16 op | u16 pos_mode | u16 flags | BSTR target | BSTR x | BSTR y | BSTR extra1 | BSTR extra2`
- `7` (`CTFVibration`): `u32 pattern | u32 duration`
- `8` (`CTFTextDisplay`): `u32 | 2×BSTR | u32 | 2×BSTR | u32 | 2×BSTR`

### Key `PropertyID` Reference
`0x01` Type, `0x04` Name, `0x05` Description, `0x06` Sharing, `0x08` InitialValue, `0x09` Retentive, `0x0A` AlarmEnabled, `0x0B` AlarmMessage (LangDB string ID), `0x0C` AlarmTrigger, `0x0E` AlarmActions (`ty=0x12`), `0x0F` AlarmAltActions (`ty=0x12`), `0x10` AlarmSeverity, `0x14..0x16` InputRange/Min/Max, `0x17..0x26` Numeric/Deviation Alarm settings, `0x29` Bytes, `0x2B` Address, `0x2F` DataFormat, `0x30` Signed, `0x34` DataOffset, `0x35` BitOffset, `0x36..0x3A` DataScaling/RawMin..ScaledMax, `0x40` EditorManagedType, `0x4D` AlarmGroup, `0x4E` LoggingGroup, `0x4F` ScanGroup, `0x50` SystemFlag, `0x51` Parent, `0x56` External, `0x5C` SymbolLink, `0x5F` Indirect, `0x60` IndirectAddress, `0x61` SharedFlag.

---

## 6. HMI Subsystems, Languages, Resources & Actions

### `LangManager/LangManagerData` (`crates/vijeo-vdz/src/langdb.rs`)
```text
0x00 u32  version (4)
0x04 u32  initial_system_language (eSysLanguage)
0x08 u32  active_user_language_id
0x0C u32  initial_user_language_id
0x10 u32  next_user_language_id
0x14 u32  next_string_id
0x18 u32  language_count
language_count × {
  u32 3 | u32 lang_id | u32 lang_num | u32 locale | u32 digit_grouping
  CLanguageFont v4 (default language font)
  BSTR language_name | BSTR description
  u32 entry_count
  entry_count × (u32 string_id | u32 2 | BSTR text | u8 has_font [| CLanguageFont v4])
}
u32 sys_lang_count | sys_lang_count × u32
u32 custom_font_map_count | custom_font_map_count × (u32 id, BSTR font_name)
u32 status_flags                // CLanguageManager+0x3C (0 in VD 6.2, 4 in VD 6.3)
[u8 slack]                      // IStream::SetSize(pos + 1)
```

### `ResourceManagerStorage/ResourceManagerStream` & `BitmapManagerData` (`crates/vijeo-vdz/src/subsystems/resources.rs`)
- `ResourceManagerStream`:
  - `version == 1` (Vijeo 6.2) omits the trailing `default_font` `CLanguageFont` present in `version >= 2` (Vijeo 6.3).
  - `CColorLibrary` v4–v5, `CImageLibrary` v4–v5, `CTextLibrary` v4–v5 (v4 carries trailing `u32 count | count × (u32 len, blob)` embedded `CExpression` + `TagDB` snapshot blobs, removed in v5), `CFontLibrary` v1–v5.
- `BitmapManagerData`: version + entries + trailing `free_ids: u32 count | count × u32`.

### `DataLoggingStorage/DataLoggingStream` (`crates/vijeo-vdz/src/subsystems/data_logging.rs`)
- Supports **v3**, **v5** (Vijeo 6.2), and **v6** (Vijeo 6.3).
- Storage target enum (`StorageTarget`): `0x00010000` (`DRAM`), `0x00020000` (`SRAM`), `0x00040000` (`SRAMANDFILE`).

### `ActionsManagerStream` & `CNativeAction` (`crates/vijeo-vdz/src/actions.rs`, `widgets/action.rs`)
- `ActionsManagerStream` v2: `u8 ver(2) | u32 res(0) | u8 trigger_count | triggers (kinds 1..=6) | u8 action_count | action_count × (BSTR desc, CActionList) | END_MARK | [u8 slack]`.
- `CNativeAction` v1..=7: `u32 ver | u32 reserved | u32 kind (eNP_ACTION_TYPE) | body (0..=3 CExpression, 0..=2 BSTR, or 0xF7 Decision with 2 nested CActionLists) | [if ver >= 6: u32 internal_id]`. All 92 `eNP_ACTION_TYPE` opcodes (`0x00..=0xFC`) are mapped in `actions::native_op_name`.

---

## 7. `GraphicalObject` Scene Graph & All 25 Screen Widget Classes

Each panel's `GraphicalObject` stream stores a tree of `Node::Leaf` and `Node::Group` (including `SmartObject`) entries. Each object begins with a common header (CLSID, object name, bounding rect `(f64 × 4)`, rotation/flags, optional animation `extension` stream) followed by `END_MARK (0x1CED50DA)` and its class-specific binary payload:

| # | Class Name | CLSID | DLL | Module (`crates/vijeo-vdz/src/widgets/`) | Versions |
|---:|---|---|---|---|---|
| 1 | `Switch` | `{9949F8A4-65DC-43A3-97E4-12D6744F1E7E}` | `Switch.dll` | `switch.rs` | v6 |
| 2 | `Lamp` | `{8E39CE53-EA76-485A-8B53-B434F5B8493C}` | `Lamp.dll` | `lamp.rs` | v4–v5 |
| 3 | `DataDisplay` | `{31C7605B-BB99-413E-97DF-630B4904884B}` | `DataDisplay.dll` | `display.rs` | v4–v6 |
| 4 | `Text` | `{7E7B8B95-7B17-11D1-9549-008029E62139}` | `TextObject.dll` | `shapes.rs` | v10 (6.2), v11+ (6.3) |
| 5 | `Rectangle` | `{7E7B8B92-7B17-11D1-9549-008029E62139}` | `Rectangle.dll` | `shapes.rs` | v1–v3 |
| 6 | `Line` | `{7E7B8B91-7B17-11D1-9549-008029E62139}` | `Line.dll` | `shapes.rs` | v1–v2 |
| 7 | `Circle` (Ellipse) | `{7E7B8B93-7B17-11D1-9549-008029E62139}` | `Ellipse.dll` | `shapes.rs` | v1–v3 |
| 8 | `Polyline` | `{7E7B8B94-7B17-11D1-9549-008029E62139}` | `Polyline.dll` | `shapes.rs` | v1–v2 |
| 9 | `Polygon` | `{7E7B8B96-7B17-11D1-9549-008029E62139}` | `Polygon.dll` | `shapes.rs` | v1–v3 |
| 10 | `Arc` | `{8126EC63-3EA2-4D30-988A-F2F14BB496F9}` | `Arc.dll` | `arc.rs` | v1–v2 |
| 11 | `Dot` | `{975F1095-4FAF-4F39-9E70-3AF003F4AC52}` | `Dot.dll` | `geometry.rs` | v1 |
| 12 | `Pie` | `{C0E3BF5B-3D58-4D95-86B1-570E00856691}` | `Pie.dll` | `geometry.rs` | v1–v3 |
| 13 | `SymPolygon` | `{40DCF99F-4F72-4324-9579-1CCC57F811FA}` | `sympolygon.dll` | `geometry.rs` | v1–v3 |
| 14 | `BezierCurve` | `{C3E49131-12E1-4B0B-B800-16EB9D8115F7}` | `BezierCurve.dll` | `geometry.rs` | v1–v2 (`i16 shading` in v2) |
| 15 | `Scale` | `{14A49847-15B6-4EEE-A41D-A4D5C716C886}` | `Scale.dll` | `geometry.rs` | v1 |
| 16 | `Image` | `{7E7B8B97-7B17-11D1-9549-008029E62139}` | `ImageObject.dll` | `image.rs` | v1–v5 |
| 17 | `NativeList` | `{D9AD76E2-1179-4E37-A116-54A90B0E7B53}` | `NativeList.dll` | `nativelist.rs` | v4–v6 |
| 18 | `TrendGraph` | `{6CC57D5D-8F9E-4643-ABBA-CF8E606875D9}` | `TrendGraph.dll` | `trend.rs` | v5–v7 |
| 19 | `BarGraph` | `{1231AE6C-E4DB-415C-B71B-086B3BC2788B}` | `BarGraph.dll` | `bargraph.rs` | v3 (all bitflags decoded) |
| 20 | `Meter` | `{EA3D9D75-06D9-416C-B794-7E520FD73B7A}` | `Meter.dll` | `meter.rs` | v3 |
| 21 | `AlarmSummary` | `{E4FAAC46-97BC-471A-A6B7-3D5C541ECBA4}` | `AlarmSummary.dll` | `alarm_summary.rs` | v6 (4 button groups) |
| 22 | `Selector` | `{93DFF242-5B73-4354-BC32-DC7248C981A9}` | `Selector.dll` | `selector.rs` | v1–v5 |
| 23 | `JpegViewer` | `{C1EA5369-C4ED-433D-9057-CCFA2DB2DB5B}` | `JpegViewer.dll` | `media.rs` | v1 |
| 24 | `Video` | `{C49EBE06-AFBE-4FE1-8C39-2A9728A815B2}` | `Video.dll` | `media.rs` | v1 |
| 25 | `TabletPart` | `{3030F383-8DB4-47E6-A77A-1E63AD52D861}` | `TabletPart.dll` | `media.rs` | v1–v2 |

### Notable Class Format Details
- **`BarGraph` v3 (`BarGraph.dll`)**:
  - `style_flags`: bit0 `auto_range` (omits `min_expr`/`max_expr`), bit1 `has_base_expr`, bit2 `display_scale` (`major_divisions`, `major_length_pct`, `major_width`, `scale_flags`), bit3 `minor_ticks` (`minor_divisions`, `minor_length_pct`, `minor_width`), bit4 `is_horizontal`, bit5 `has_bar_style`.
  - Followed by `bar_width_pct: u16`, `CImageInfo`, `trans_color_enabled: u8`, `trans_color: u32`, `alarm_flags: u8` (bits 1..=4 gate 4 optional alarm band `Expr`s), `CLabelStorage`, optional `label_location: u8` (`labels.kind != 0`), optional 8-byte `BarLabelNumFormat` (`labels.kind ∈ {1, 2}`), `display_flags: u8`, `scale_expr: Expr`, optional `title_label`/`low_limit_expr`/`high_limit_expr`/`target_expr` (gated by `display_flags` bits 0, 2, 3, 4), `aux_bstr`, `ColorBlock`, `security_group`, `style_name`, `END_MARK`, and optional clipboard `NativePart`.
- **`AlarmSummary` v6 (`AlarmSummary.dll`)**:
  - Stores **4 button groups** (`4 × (u32 count, count × AlarmButton)` — 84 bytes per button), not 1 group + 12-byte tail.
  - Preserves null vs empty `alarm_group_name` BSTR (`00 00 00 00` vs `02 00 00 00 00 00`).
- **`Selector` v5 (`Selector.dll`)**:
  - `u32 version | u8 save_flags | u16 selector_type | u16 num_positions | u16 var_type | [if 3: string_values] | Expr variable | [if selector_type != 0: 4×u16 linear_geom] | u16 start_angle | u16 end_angle | f32 radius | u16 indicator_style | u8 mid_flags | [bit0: 2×u16] | [bit2: position_actions (u16 list_count × (u16 op_count × CNativeAction))] | u32 transparent_color | CImageInfo | u16 image_mode | CLabelStorage | [if kind != 0: u8 label_flag] | u8 tail_flags | u16 extra_flag | [if != 0: u16 + u32] | [tail_flags bits 0,2,3,4] | BSTR aux | ColorBlock | BSTR security_group | BSTR style_name | END_MARK | [NativePart]`.

---

## 8. Vijeo-Designer 6.2 SP9 vs 6.3 Binary Compatibility Notes

| Area | Vijeo-Designer 6.2 SP9 | Vijeo-Designer 6.3 |
|---|---|---|
| `Text` widget (`TextObject.dll`) | Version `10`: when `save_flags & 1 != 0`, omits leading `u32` flag before `LanguageDataList`. | Version `11+`: includes leading `u32` flag. |
| `ResourceManagerStream` | Version `1`: no trailing `default_font`; `CColorLibrary`/`CImageLibrary`/`CTextLibrary` v4; `CFontLibrary` v1–v4. | Version `2`: appends `default_font` (`CLanguageFont`); libraries v5. |
| `DataLoggingStream` | Versions `3` & `5`. | Version `6`. |
| `BitmapManagerData` | Trailing `free_ids: Vec<u32>`. | Trailing `free_ids: Vec<u32>`. |
| `TagDatabase` `ty = 0x12` | Present on alarms with attached actions (`CFuncKeyArrayWrapper`). | Identical `CFuncKeyArrayWrapper` layout. |
| `TISNameServer/NameService` | Retained in projects originally created in Vijeo 4.x/5.x and upgraded. | Superseded by `/Services/NameServer`. |
