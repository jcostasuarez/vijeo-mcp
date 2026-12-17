# Compiles Vijeo action scripts using its own compiler (ScriptEngine.dll, 32-bit COM, in-process).
# Launched by script.rs using 32-bit PowerShell (SysWOW64).
#
# Modes:
# - Persistent server (default, without VIJEO_MCP_SCRIPT_IN):
#     Emits {"ready":true} on stdout and serves NDJSON requests on stdin:
#       {"batches":[{"symbols":[[name,type],...],"objects":[[name,objType],...],"scripts":[source,...]}]}
#     Replies with one JSON line per request:
#       {"ok":true,"batches":[[{"compiled":"...","errors":[...],"warnings":[...]}]]}
#     Exits cleanly when stdin is closed.
# - One-shot (if VIJEO_MCP_SCRIPT_IN points to a JSON file): writes the JSON array of results and exits.
#
# Environment variables:
#   VIJEO_MCP_MATH_XML    Installation's MathMethodDefine.xml (Math methods)
#   VIJEO_MCP_BRIDGE_DLL  Cache path for the compiled C# DLL (avoids spawning csc.exe on every startup)
#   VIJEO_MCP_SCRIPT_IN   (optional) one-shot mode with a JSON file
#   VIJEO_MCP_SCRIPT_LOG  (optional) debug log file for validator queries
$ErrorActionPreference = 'Stop'
$cs = @'
using System;
using System.Collections;
using System.Collections.Generic;
using System.IO;
using System.Runtime.InteropServices;
using System.Text;
using System.Web.Script.Serialization;
using System.Xml;

[ComImport, Guid("df1bac2b-c11d-49b4-accc-128b4f933559"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
public interface IObjectMethodValidate {
  [PreserveSig] int Initialize(IntPtr a, IntPtr b, IntPtr c, IntPtr d);
  [PreserveSig] int IsObject([MarshalAs(UnmanagedType.BStr)] string name, IntPtr type);
  [PreserveSig] int IsTag([MarshalAs(UnmanagedType.BStr)] string name, IntPtr type, IntPtr indirect, IntPtr accessible, IntPtr system, IntPtr inFolder);
  [PreserveSig] int GetObjectNames([MarshalAs(UnmanagedType.BStr)] string t, IntPtr names, IntPtr n);
  [PreserveSig] int GetFuncSignature([MarshalAs(UnmanagedType.BStr)] string t, [MarshalAs(UnmanagedType.BStr)] string m, IntPtr sigs, IntPtr n);
  [PreserveSig] int GetTypeFieldMethodNames([MarshalAs(UnmanagedType.BStr)] string t, IntPtr f, IntPtr m, IntPtr p, IntPtr nf, IntPtr nm, IntPtr np);
  [PreserveSig] int IsField([MarshalAs(UnmanagedType.BStr)] string t, [MarshalAs(UnmanagedType.BStr)] string f, IntPtr type);
  [PreserveSig] int AddObjects(IntPtr a, IntPtr b, int n);
  [PreserveSig] int AddTags(IntPtr a, IntPtr b, int n);
  [PreserveSig] int AddMethods(IntPtr a, IntPtr b, int n);
  [PreserveSig] int AddFields(IntPtr a, IntPtr b, int n);
  [PreserveSig] int RemoveMethods(IntPtr a, IntPtr b, int n);
  [PreserveSig] int RemoveFields(IntPtr a, IntPtr b, int n);
  [PreserveSig] int RemoveObjects(IntPtr a, IntPtr b, int n);
  [PreserveSig] int RemoveTags(IntPtr a, int n);
  [PreserveSig] int RemoveAll();
  [PreserveSig] int IsSubclass([MarshalAs(UnmanagedType.BStr)] string a, [MarshalAs(UnmanagedType.BStr)] string b);
  [PreserveSig] int GetTargetName(IntPtr name);
  [PreserveSig] int GetCGPanelName(IntPtr name);
  [PreserveSig] int SetGlobalUpdateLock(int l);
  [PreserveSig] int GetTagType([MarshalAs(UnmanagedType.BStr)] string name, IntPtr t);
  [PreserveSig] int IsTagMethod([MarshalAs(UnmanagedType.BStr)] string m);
  [PreserveSig] int GetBuildTargetName([MarshalAs(UnmanagedType.BStr)] string a, IntPtr b);
  [PreserveSig] int IsTagType([MarshalAs(UnmanagedType.BStr)] string t);
}

// Internal interface (not in the typelib): ScriptEngine queries it on the validator before registering each
// declared local variable and only registers it if Ext28 returns non-zero. Same order as IObjectMethodValidate + 3 slots.
[ComVisible(true), Guid("b134325e-cc50-4974-a437-2b41c0c04a7c"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
public interface IObjectMethodValidate2 {
  [PreserveSig] int Initialize(IntPtr a, IntPtr b, IntPtr c, IntPtr d);
  [PreserveSig] int IsObject([MarshalAs(UnmanagedType.BStr)] string name, IntPtr type);
  [PreserveSig] int IsTag([MarshalAs(UnmanagedType.BStr)] string name, IntPtr type, IntPtr indirect, IntPtr accessible, IntPtr system, IntPtr inFolder);
  [PreserveSig] int GetObjectNames([MarshalAs(UnmanagedType.BStr)] string t, IntPtr names, IntPtr n);
  [PreserveSig] int GetFuncSignature([MarshalAs(UnmanagedType.BStr)] string t, [MarshalAs(UnmanagedType.BStr)] string m, IntPtr sigs, IntPtr n);
  [PreserveSig] int GetTypeFieldMethodNames([MarshalAs(UnmanagedType.BStr)] string t, IntPtr f, IntPtr m, IntPtr p, IntPtr nf, IntPtr nm, IntPtr np);
  [PreserveSig] int IsField([MarshalAs(UnmanagedType.BStr)] string t, [MarshalAs(UnmanagedType.BStr)] string f, IntPtr type);
  [PreserveSig] int AddObjects(IntPtr a, IntPtr b, int n);
  [PreserveSig] int AddTags(IntPtr a, IntPtr b, int n);
  [PreserveSig] int AddMethods(IntPtr a, IntPtr b, int n);
  [PreserveSig] int AddFields(IntPtr a, IntPtr b, int n);
  [PreserveSig] int RemoveMethods(IntPtr a, IntPtr b, int n);
  [PreserveSig] int RemoveFields(IntPtr a, IntPtr b, int n);
  [PreserveSig] int RemoveObjects(IntPtr a, IntPtr b, int n);
  [PreserveSig] int RemoveTags(IntPtr a, int n);
  [PreserveSig] int RemoveAll();
  [PreserveSig] int IsSubclass([MarshalAs(UnmanagedType.BStr)] string a, [MarshalAs(UnmanagedType.BStr)] string b);
  [PreserveSig] int GetTargetName(IntPtr name);
  [PreserveSig] int GetCGPanelName(IntPtr name);
  [PreserveSig] int SetGlobalUpdateLock(int l);
  [PreserveSig] int GetTagType([MarshalAs(UnmanagedType.BStr)] string name, IntPtr t);
  [PreserveSig] int IsTagMethod([MarshalAs(UnmanagedType.BStr)] string m);
  [PreserveSig] int GetBuildTargetName([MarshalAs(UnmanagedType.BStr)] string a, IntPtr b);
  [PreserveSig] int IsTagType([MarshalAs(UnmanagedType.BStr)] string t);
  [PreserveSig] int Ext27(IntPtr a, IntPtr b, IntPtr c);
  [PreserveSig] int Ext28();
  [PreserveSig] int Ext29(IntPtr v);
}

[ComImport, Guid("8890a1b1-c4a6-41c7-ad6b-44f7746c3d76"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
public interface IScriptValidate {
  [PreserveSig] int Validate([MarshalAs(UnmanagedType.BStr)] string src, short mode, IObjectMethodValidate v, out int o1,
    out IntPtr s1, out IntPtr compiled, out IntPtr s3, out IntPtr s4, out int b1, out int b2, ushort a11);
}

[ComImport, Guid("9e100f5b-98f3-46f2-88f1-10fc2c1da2ca"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
public interface IScriptValidateEvent {
  [PreserveSig] int ReportError(int code, int line, int column, [MarshalAs(UnmanagedType.BStr)] string msg, int d, [MarshalAs(UnmanagedType.BStr)] string e);
  [PreserveSig] int ReportWarning(int code, int line, int column, [MarshalAs(UnmanagedType.BStr)] string msg, int d, [MarshalAs(UnmanagedType.BStr)] string e);
}

[ComVisible(true), ClassInterface(ClassInterfaceType.None)]
public class Sink : IScriptValidateEvent {
  public List<Dictionary<string, object>> Errors = new List<Dictionary<string, object>>();
  public List<Dictionary<string, object>> Warnings = new List<Dictionary<string, object>>();
  static Dictionary<string, object> M(int code, int line, int column, string msg) {
    var d = new Dictionary<string, object>(); d["code"] = code; d["line"] = line; d["column"] = column; d["message"] = msg; return d;
  }
  public int ReportError(int code, int line, int column, string msg, int d, string e) { Errors.Add(M(code, line, column, msg)); return 0; }
  public int ReportWarning(int code, int line, int column, string msg, int d, string e) { Warnings.Add(M(code, line, column, msg)); return 0; }
}

[ComVisible(true), ClassInterface(ClassInterfaceType.None)]
public class Validator : IObjectMethodValidate, IObjectMethodValidate2 {
  public int Ext27(IntPtr a, IntPtr b, IntPtr c) { return unchecked((int)0x80004001); }
  public int Ext28() { return 1; }
  public int Ext29(IntPtr v) { return unchecked((int)0x80004001); }
  public Dictionary<string, string> Tags = new Dictionary<string, string>();
  public HashSet<string> Folders = new HashSet<string>();
  public Dictionary<string, string> Objects = new Dictionary<string, string>(BaseObjects);
  // type -> method -> signatures
  public Dictionary<string, Dictionary<string, List<string>>> Sigs;
  // type -> field -> field type
  public Dictionary<string, Dictionary<string, string>> Fields;

  static readonly Dictionary<string, string> BaseObjects = new Dictionary<string, string> {
    { "Sys", "LSys" },
    { "Math", "LMath" },
    { "String", "LString" },
    { "Sound", "LSound" },
    { "TextFile", "LTextFile" },
    { "DiagBuffer", "LDiagBuffer" },
    { "Integer", "LInteger" },
    { "Float", "LFloat" },
    { "Double", "LDouble" },
    { "Long", "LLong" },
    { "Short", "LShort" },
    { "Byte", "LByte" },
    { "Boolean", "LBoolean" },
    { "Character", "LCharacter" },
    { "System", "LSystem" }
  };

  // VIJEO_MCP_SCRIPT_LOG=<file>: logs every engine query (for debugging what it asks).
  static readonly string LogPath = Environment.GetEnvironmentVariable("VIJEO_MCP_SCRIPT_LOG");
  public static int L(int hr, string what) { if (!string.IsNullOrEmpty(LogPath)) File.AppendAllText(LogPath, what + " -> " + hr + "\r\n"); return hr; }
  static void Str(IntPtr p, string s) { if (p != IntPtr.Zero) Marshal.WriteIntPtr(p, Marshal.StringToBSTR(s)); }
  static void Int(IntPtr p, int v) { if (p != IntPtr.Zero) Marshal.WriteInt32(p, v); }

  public Validator(Dictionary<string, Dictionary<string, List<string>>> sigs, Dictionary<string, Dictionary<string, string>> fields) {
    Sigs = sigs;
    Fields = fields;
  }

  // Types as returned by Vijeo's IsTag (ScriptEngine global strings): LTag.BOOL, LTag.INTEGER, LTag.REAL,
  // LTag.STRING, LBaseTag (structure), and LFolder.
  public void AddTag(string name, string type) {
    Tags[name] = type == "BaseTag" ? "LBaseTag" : "LTag." + type;
    for (int i = name.IndexOf('.'); i > 0; i = name.IndexOf('.', i + 1)) Folders.Add(name.Substring(0, i));
  }

  public void AddObject(string name, string type) {
    if (!string.IsNullOrEmpty(name) && !string.IsNullOrEmpty(type)) Objects[name] = type;
  }

  public int Initialize(IntPtr a, IntPtr b, IntPtr c, IntPtr d) { return 0; }
  public int IsObject(string name, IntPtr type) {
    string t; bool ok = Objects.TryGetValue(name, out t);
    Str(type, ok ? t : "");
    return L(ok ? 0 : 1, "IsObject(" + name + ")");
  }
  public int IsTag(string name, IntPtr type, IntPtr indirect, IntPtr accessible, IntPtr system, IntPtr inFolder) {
    string t; Int(indirect, 0); Int(system, (!string.IsNullOrEmpty(name) && name[0] == '_') ? 1 : 0);
    if (Tags.TryGetValue(name, out t)) {
      Str(type, t); Int(accessible, 1); Int(inFolder, name.IndexOf('.') > 0 ? 1 : 0);
      return L(0, "IsTag(" + name + ")=" + t);
    }
    Int(accessible, 0); Int(inFolder, 0);
    if (Folders.Contains(name)) { Str(type, "LFolder"); return L(0, "IsTag(" + name + ")=LFolder"); }
    Str(type, ""); return L(1, "IsTag(" + name + ")");
  }
  public int GetObjectNames(string t, IntPtr names, IntPtr n) {
    Int(n, 0); if (names != IntPtr.Zero) Marshal.WriteIntPtr(names, IntPtr.Zero);
    return L(1, "GetObjectNames(" + t + ")");
  }
  public int GetFuncSignature(string t, string m, IntPtr sigs, IntPtr n) {
    Dictionary<string, List<string>> mm; List<string> l;
    if (!Sigs.TryGetValue(t ?? "", out mm) || !mm.TryGetValue(m, out l)) return L(1, "GetFuncSignature(" + t + ", " + m + ")");
    L(0, "GetFuncSignature(" + t + ", " + m + ")=" + string.Join("|", l.ToArray()));
    if (sigs != IntPtr.Zero && n != IntPtr.Zero) {
      IntPtr a = Marshal.AllocCoTaskMem(IntPtr.Size * l.Count);
      for (int i = 0; i < l.Count; i++) Marshal.WriteIntPtr(a, i * IntPtr.Size, Marshal.StringToBSTR(l[i]));
      Marshal.WriteIntPtr(sigs, a); Marshal.WriteInt32(n, l.Count);
    }
    return 0;
  }
  public int GetTypeFieldMethodNames(string t, IntPtr f, IntPtr m, IntPtr p, IntPtr nf, IntPtr nm, IntPtr np) {
    foreach (var q in new[] { f, m, p }) if (q != IntPtr.Zero) Marshal.WriteIntPtr(q, IntPtr.Zero);
    Int(nf, 0); Int(nm, 0); Int(np, 0); return L(1, "GetTypeFieldMethodNames(" + t + ")");
  }
  public int IsField(string t, string f, IntPtr type) {
    Dictionary<string, string> ff; string ft;
    if (Fields.TryGetValue(t ?? "", out ff) && ff.TryGetValue(f, out ft)) {
      Str(type, ft);
      return L(0, "IsField(" + t + ", " + f + ")=" + ft);
    }
    if (t == "LSys" && !string.IsNullOrEmpty(f) && f.StartsWith("INFO_")) {
      Str(type, "I");
      return L(0, "IsField(" + t + ", " + f + ")=I");
    }
    Str(type, "");
    return L(1, "IsField(" + t + ", " + f + ")");
  }
  public int AddObjects(IntPtr a, IntPtr b, int n) { return 0; }
  public int AddTags(IntPtr a, IntPtr b, int n) { return 0; }
  public int AddMethods(IntPtr a, IntPtr b, int n) { return 0; }
  public int AddFields(IntPtr a, IntPtr b, int n) { return 0; }
  public int RemoveMethods(IntPtr a, IntPtr b, int n) { return 0; }
  public int RemoveFields(IntPtr a, IntPtr b, int n) { return 0; }
  public int RemoveObjects(IntPtr a, IntPtr b, int n) { return 0; }
  public int RemoveTags(IntPtr a, int n) { return 0; }
  public int RemoveAll() { return 0; }
  public int IsSubclass(string a, string b) { return L(1, "IsSubclass(" + a + ", " + b + ")"); }
  public int GetTargetName(IntPtr name) { Str(name, "Target1"); return 0; }
  public int GetCGPanelName(IntPtr name) { Str(name, "Panel1"); return 0; }
  public int SetGlobalUpdateLock(int l) { return 0; }
  public int GetTagType(string name, IntPtr t) { if (t != IntPtr.Zero) Marshal.WriteInt16(t, 0); return L(1, "GetTagType(" + name + ")"); }
  public int IsTagMethod(string m) {
    foreach (var t in new[] { "LTag.BOOL", "LTag.INTEGER", "LTag.REAL", "LTag.STRING" }) {
      Dictionary<string, List<string>> mm;
      if (Sigs.TryGetValue(t, out mm) && mm.ContainsKey(m)) return L(0, "IsTagMethod(" + m + ")");
    }
    return L(1, "IsTagMethod(" + m + ")");
  }
  public int GetBuildTargetName(string a, IntPtr b) { Str(b, a); return 0; }
  public int IsTagType(string t) { return L(1, "IsTagType(" + t + ")"); }
}

public static class Compiler {
  // Signatures from ScriptEngine's internal table (FUN_61720bec) plus CgpTag.class runtime overloads
  // (notably write(Z)V, accepted by Vijeo Designer on tags), comma-separated as required by GetFuncSignature:
  // I int, J long, F float, D double, Z boolean, C char, S short, B byte, LString String, V void.
  static readonly string[] TagMethods = {
    "write=(I)V", "write=(Z)V", "write=(F)V", "write=(LString)V", "getIntValue=()I", "getFloatValue=()F", "getStringValue=()LString",
    "flushToStorage=()Z", "toString=()LString", "isDataQualityGood=()Z", "getIntValues=()I", "getFloatValues=()F",
    "getSize=()I", "sendData=()V", "add=()V", "ack=()Z", "setLabel=(LString)Z",
    "continueDisplay=(I)Z", "trigger=(I)Z" };
  static readonly string[] IntTagMethods = { "X=(I)Z", "XW=(I,Z)V", "getMin=()I", "getMax=()I", "enableScaling=(I,I,I,I)V", "setMinMaxValues=(I,I)V" };
  static readonly string[] FloatTagMethods = { "getMin=()F", "getMax=()F", "enableScaling=(F,F,F,F)V", "setMinMaxValues=(F,F)V" };

  static readonly string[] SysMethods = {
    "createProcess=(LString,LString)I", "removeProcess=(I)Z", "isPlatform=(I)Z", "exitRuntime=()V",
    "setTime=(I,I,I)Z", "setDate=(I,I,I)Z", "vibrationOn=()V", "vibrationOff=()V", "systemWindowShow=(Z)V",
    "beep=(Z)V", "logout=()V", "flushAllDataLogging=()V", "dataLoggingFlushAll=()V", "clearAllDataLoggingInMemory=()V",
    "getLastFieldRequested=()I", "getLastFieldUpdated=()I", "getInfoString=(LgetInfoString)LString", "getInfoInt=(LgetInfoInt)I",
    "controllerStart=()V", "controllerStop=()V", "login=(LString,LString)V", "validateUser=(LString,LString,LString)V",
    "clearBiometricSwitch=()I", "getTemperature=()I",
    "setTargetIPAddress=(LString,LString,LString)Z", "setTargetIPAddress=(LString,LString,LString,I)Z",
    "computeMD5byString=(LString)LString", "computeMD5byData=(B[)LString" };

  static readonly string[] SysFields = {
    "HMI=I", "PROEVIEW=I", "WEBGATE=I",
    "IP_ADDRESS_1=I", "IP_ADDRESS_2=I", "SUBNET_MASK=I", "SUBNET_MASK_1=I", "SUBNET_MASK_2=I",
    "DEFAULT_GTWY=I", "DEFAULT_GTWY_1=I", "DEFAULT_GTWY_2=I",
    "MAC_ADDRESS_1=I", "MAC_ADDRESS_2=I", "DNS_ADDRESS_1=I", "DNS_ADDRESS_2=I",
    "BUILD_NUM=I", "VERSION_NUM=I", "PROJECT_NAME=I", "TARGET_NAME=I", "TARGET_TYPE=I",
    "TOTAL_DRAM_USAGE=I", "FREE_KBYTE_MAIN=I", "FREE_KBYTE_SECONDARY=I", "FREE_KBYTE_OPTIONAL=I",
    "APPLICATION_BUILD_DATE=I", "APPLICATION_BUILD_TIME=I", "HMI_APPLICATION_CHECKSUM=I", "STATION_NUMBER=I",
    "DRAM=I", "MAIN=I", "SECONDARY=I", "OPTIONAL=I" };

  static readonly string[] MathFields = { "PI=D", "E=D" };

  static readonly string[] PopupWindowMethods = {
    "open=()Z", "open=(Z)I", "open=(I,I)Z", "close=()V", "show=()V",
    "move=(I,I)Z", "moveOffset=(I,I)Z", "getStatus=()I",
    "changePanel=(I)Z", "getPanelID=()I", "previousPanel=()V" };

  static readonly string[] SoundMethods = {
    "play=(LString)Z", "loop=(LString,I)Z", "stop=()V" };

  static readonly string[] AlarmGroupMethods = {
    "ackAll=(I)I", "ackAll=()I", "getCurrent=()I", "getSum=()I", "clearSum=()V" };

  static readonly string[] AlarmMethods = {
    "ackAll=(I)I", "ackAll=()I", "getCurrent=()I", "getSum=()I", "clearSum=()V",
    "ack=()Z", "clear=(I)Z", "clearAll=(I)I", "nextScreen=()Z", "pageUp=()Z", "pageDown=()Z",
    "cursorUp=(I)I", "cursorDown=(I)I", "cursorOn=()V", "cursorOff=()V",
    "moveTop=(I)I", "moveBottom=(I)I", "showSubDisplay=()I",
    "delete=(I)I", "deleteAll=(I,I)I", "jumpTo=(I)V", "setFrame=(I)V" };

  static readonly string[] RecipeMethods = {
    "sendRecipe=(I)Z", "sendRecipe=()Z", "getRecipe=(I)Z", "saveRecipe=(I)Z",
    "deleteRecipe=(I)Z", "selectRecipe=(I)Z", "getCurrentRecipeID=()I",
    "getLastError=()I", "isBusy=()Z", "open=()Z", "close=()V" };

  static readonly string[] TextFileMethods = {
    "TextFile=()V", "TextFile=(LString)V",
    "open=(LString)I", "open=(LString,I)I", "close=()I",
    "readLn=()LString", "read=(I)LString", "read=()LString",
    "write=(LString)I", "writeLn=(LString)I",
    "eof=()Z", "exists=(LString)Z", "delete=(LString)Z", "getLength=()I", "seek=(I)I" };

  static readonly string[] TextFileFields = {
    "FILE_OPEN_SUCCESS=I", "FILE_NOT_FOUND=I", "FILE_OTHER_FILE_OPEN=I", "FILE_CANNOT_OPEN=I",
    "FILE_CLOSE_SUCCESS=I", "FILE_NOT_OPEN=I", "FILE_CANNOT_CLOSE=I" };

  static readonly string[] PanelMethods = {
    "getArea=()V", "getRepeatCount=()I", "getTag=()V",
    "intersects=()Z", "containPoint=(I,I)Z",
    "onPointerPress=()V", "onVariableChange=()V", "onPointerRelease=()V" };

  static readonly string[] PanelFields = { "left=I", "top=I", "right=I", "bottom=I" };

  static readonly string[] ProtocolMethods = {
    "openConfig=()V", "commitConfig=()V", "getStringProperty=(LString)LString",
    "getProperty=(LString)I[", "setProperty=(LString,I[)B" };

  static readonly string[] VideoMethods = {
    "toggleVideoInput=()V", "stop=()V", "play=()V", "pause=()V",
    "record=()V", "fastForward=()V", "rewind=()V", "snapshot=()V" };

  static readonly string[] DiagBufferMethods = {
    "addMessage=(S)V", "getStatusWords=()V", "getDfbName=()LString", "decodeStatusWords=()V" };

  static readonly string[] IntegerMethods = {
    "parseInt=(LString)I", "parseInt=(LString,I)I",
    "toString=(I)LString", "toString=(I,I)LString",
    "toHexString=(I)LString", "toBinaryString=(I)LString", "toOctalString=(I)LString",
    "valueOf=(LString)I", "valueOf=(I)I" };
  static readonly string[] IntegerFields = { "MAX_VALUE=I", "MIN_VALUE=I" };

  static readonly string[] FloatMethods = {
    "parseFloat=(LString)F", "toString=(F)LString", "isNaN=(F)Z", "isInfinite=(F)Z",
    "floatToIntBits=(F)I", "intBitsToFloat=(I)F" };
  static readonly string[] FloatFields = { "MAX_VALUE=F", "MIN_VALUE=F", "NaN=F" };

  static readonly string[] DoubleMethods = {
    "parseDouble=(LString)D", "toString=(D)LString", "isNaN=(D)Z", "isInfinite=(D)Z",
    "doubleToLongBits=(D)J", "longBitsToDouble=(J)D" };
  static readonly string[] DoubleFields = { "MAX_VALUE=D", "MIN_VALUE=D", "NaN=D" };

  static readonly string[] LongMethods = {
    "parseLong=(LString)J", "parseLong=(LString,I)J", "toString=(J)LString", "toHexString=(J)LString" };
  static readonly string[] LongFields = { "MAX_VALUE=J", "MIN_VALUE=J" };

  static readonly string[] ShortMethods = { "parseShort=(LString)S", "toString=(S)LString" };
  static readonly string[] ShortFields = { "MAX_VALUE=S", "MIN_VALUE=S" };

  static readonly string[] ByteMethods = { "parseByte=(LString)B", "toString=(B)LString" };
  static readonly string[] ByteFields = { "MAX_VALUE=B", "MIN_VALUE=B" };

  static readonly string[] BooleanMethods = { "parseBoolean=(LString)Z", "toString=(Z)LString" };
  static readonly string[] BooleanFields = { "TRUE=Z", "FALSE=Z" };

  static readonly string[] CharacterMethods = {
    "isDigit=(C)Z", "isLetter=(C)Z", "isLetterOrDigit=(C)Z", "isWhitespace=(C)Z",
    "isUpperCase=(C)Z", "isLowerCase=(C)Z", "toUpperCase=(C)C", "toLowerCase=(C)C", "toString=(C)LString" };

  static readonly string[] SystemMethods = {
    "currentTimeMillis=()J", "gc=()V", "exit=(I)V",
    "arraycopy=(LObject,I,LObject,I,I)V", "arraycopy=(I[,I,I[,I,I)V",
    "arraycopy=(B[,I,B[,I,I)V", "arraycopy=(F[,I,F[,I,I)V", "arraycopy=(LString[,I,LString[,I,I)V" };

  // Java String and StringBuffer: ScriptEngine's internal table only lists names (with signature "()V");
  // signatures follow java.lang (C = char).
  static readonly string[] StringMethods = {
    "String=()V", "String=(LString)V", "length=()I", "charAt=(I)C",
    "indexOf=(I)I", "indexOf=(LString)I", "indexOf=(I,I)I", "indexOf=(LString,I)I",
    "lastIndexOf=(I)I", "lastIndexOf=(LString)I", "lastIndexOf=(I,I)I", "lastIndexOf=(LString,I)I",
    "substring=(I)LString", "substring=(I,I)LString", "equals=(LString)Z", "equalsIgnoreCase=(LString)Z",
    "startsWith=(LString)Z", "startsWith=(LString,I)Z", "endsWith=(LString)Z", "compareTo=(LString)I",
    "concat=(LString)LString", "replace=(C,C)LString", "toUpperCase=()LString", "toLowerCase=()LString", "trim=()LString",
    "toString=()LString", "hashCode=()I", "intern=()LString",
    "regionMatches=(I,LString,I,I)Z", "regionMatches=(Z,I,LString,I,I)Z",
    "valueOf=(I)LString", "valueOf=(J)LString", "valueOf=(F)LString", "valueOf=(D)LString", "valueOf=(Z)LString", "valueOf=(C)LString" };
  static readonly string[] StringBufferMethods = {
    "StringBuffer=()V", "StringBuffer=(I)V", "StringBuffer=(LString)V",
    "append=(LString)LStringBuffer", "append=(I)LStringBuffer", "append=(J)LStringBuffer", "append=(F)LStringBuffer",
    "append=(D)LStringBuffer", "append=(Z)LStringBuffer", "append=(C)LStringBuffer",
    "insert=(I,LString)LStringBuffer", "insert=(I,I)LStringBuffer", "insert=(I,J)LStringBuffer", "insert=(I,F)LStringBuffer",
    "insert=(I,D)LStringBuffer", "insert=(I,Z)LStringBuffer", "insert=(I,C)LStringBuffer",
    "length=()I", "capacity=()I", "ensureCapacity=(I)V", "setLength=(I)V", "setCharAt=(I,C)V", "charAt=(I)C",
    "reverse=()LStringBuffer", "toString=()LString" };

  static void AddSig(Dictionary<string, Dictionary<string, List<string>>> sigs, string type, string method, string sig) {
    Dictionary<string, List<string>> m; if (!sigs.TryGetValue(type, out m)) sigs[type] = m = new Dictionary<string, List<string>>();
    List<string> l; if (!m.TryGetValue(method, out l)) m[method] = l = new List<string>();
    if (!l.Contains(sig)) l.Add(sig);
  }
  static void AddAllSigs(Dictionary<string, Dictionary<string, List<string>>> sigs, string type, string[] list) {
    foreach (var s in list) { int i = s.IndexOf('='); AddSig(sigs, type, s.Substring(0, i), s.Substring(i + 1)); }
  }
  static void AddAllFields(Dictionary<string, Dictionary<string, string>> fields, string type, string[] list) {
    Dictionary<string, string> m; if (!fields.TryGetValue(type, out m)) fields[type] = m = new Dictionary<string, string>();
    foreach (var s in list) { int i = s.IndexOf('='); m[s.Substring(0, i)] = s.Substring(i + 1); }
  }
  static string Code(string t) {
    switch (t) {
      case "Int": case "SysInfoInt": case "SysInfoString": return "I";
      case "Long": return "J"; case "Float": return "F"; case "Double": return "D";
      case "Boolean": return "Z"; case "String": return "LString"; case "Void": return "V"; default: return "I";
    }
  }
  static void AddMath(Dictionary<string, Dictionary<string, List<string>>> sigs, Dictionary<string, Dictionary<string, string>> fields, string path) {
    if (string.IsNullOrEmpty(path) || !File.Exists(path)) return;
    var doc = new XmlDocument(); doc.Load(path);
    foreach (XmlElement holder in doc.SelectNodes("//GlobalMethods | //ClassDefine[@ClassName='Math']")) {
      string type = holder.Name == "GlobalMethods" ? "" : "LMath";
      foreach (XmlElement m in holder.SelectNodes("Methods/Method")) {
        foreach (XmlElement o in m.SelectNodes("Overloads/Overload")) {
          var ps = new List<string>();
          foreach (XmlElement p in o.SelectNodes("Parameters/Parameter")) if (p.GetAttribute("Type") != "Void") ps.Add(Code(p.GetAttribute("Type")));
          AddSig(sigs, type, m.GetAttribute("MethodName"), "(" + string.Join(",", ps.ToArray()) + ")" + Code(o.GetAttribute("ReturnType")));
        }
      }
    }
    foreach (XmlElement c in doc.SelectNodes("//ConstantDefines/ConstantDefine")) {
      string name = c.GetAttribute("Name");
      if (!string.IsNullOrEmpty(name)) {
        Dictionary<string, string> m; if (!fields.TryGetValue("LSys", out m)) fields["LSys"] = m = new Dictionary<string, string>();
        m[name] = "I";
      }
    }
  }

  static void BuildTables(string mathXml, out Dictionary<string, Dictionary<string, List<string>>> sigs, out Dictionary<string, Dictionary<string, string>> fields) {
    sigs = new Dictionary<string, Dictionary<string, List<string>>>();
    fields = new Dictionary<string, Dictionary<string, string>>();
    foreach (var t in new[] { "LTag.BOOL", "LTag.INTEGER", "LTag.REAL", "LTag.STRING", "LBaseTag" }) AddAllSigs(sigs, t, TagMethods);
    AddAllSigs(sigs, "LTag.BOOL", IntTagMethods);
    AddAllSigs(sigs, "LTag.INTEGER", IntTagMethods);
    AddAllSigs(sigs, "LTag.REAL", FloatTagMethods);
    AddAllSigs(sigs, "LSys", SysMethods);
    AddAllSigs(sigs, "LPopupWindow", PopupWindowMethods);
    AddAllSigs(sigs, "LSound", SoundMethods);
    AddAllSigs(sigs, "LAlarmGroup", AlarmGroupMethods);
    AddAllSigs(sigs, "LAlarm", AlarmMethods);
    AddAllSigs(sigs, "LRecipe", RecipeMethods);
    AddAllSigs(sigs, "LTextFile", TextFileMethods);
    AddAllSigs(sigs, "LPanel", PanelMethods);
    AddAllSigs(sigs, "LProtocol", ProtocolMethods);
    AddAllSigs(sigs, "LVideo", VideoMethods);
    AddAllSigs(sigs, "LDiagBuffer", DiagBufferMethods);
    AddAllSigs(sigs, "LInteger", IntegerMethods);
    AddAllSigs(sigs, "LFloat", FloatMethods);
    AddAllSigs(sigs, "LDouble", DoubleMethods);
    AddAllSigs(sigs, "LLong", LongMethods);
    AddAllSigs(sigs, "LShort", ShortMethods);
    AddAllSigs(sigs, "LByte", ByteMethods);
    AddAllSigs(sigs, "LBoolean", BooleanMethods);
    AddAllSigs(sigs, "LCharacter", CharacterMethods);
    AddAllSigs(sigs, "LSystem", SystemMethods);
    AddAllSigs(sigs, "LString", StringMethods);
    AddAllSigs(sigs, "LStringBuffer", StringBufferMethods);

    AddAllFields(fields, "LSys", SysFields);
    AddAllFields(fields, "LMath", MathFields);
    AddAllFields(fields, "LTextFile", TextFileFields);
    AddAllFields(fields, "LPanel", PanelFields);
    AddAllFields(fields, "LInteger", IntegerFields);
    AddAllFields(fields, "LFloat", FloatFields);
    AddAllFields(fields, "LDouble", DoubleFields);
    AddAllFields(fields, "LLong", LongFields);
    AddAllFields(fields, "LShort", ShortFields);
    AddAllFields(fields, "LByte", ByteFields);
    AddAllFields(fields, "LBoolean", BooleanFields);

    AddMath(sigs, fields, mathXml);
  }

  static List<object> CompileOneBatch(
      IScriptValidate engine,
      System.Runtime.InteropServices.ComTypes.IConnectionPoint cp,
      Dictionary<string, Dictionary<string, List<string>>> sigs,
      Dictionary<string, Dictionary<string, string>> fields,
      Dictionary<string, object> batch) {
    var v = new Validator(sigs, fields);
    object symsObj;
    if (batch.TryGetValue("symbols", out symsObj) && symsObj is ArrayList) {
      foreach (object o in (ArrayList)symsObj) {
        var p = (ArrayList)o;
        v.AddTag((string)p[0], (string)p[1]);
      }
    }
    object objsObj;
    if (batch.TryGetValue("objects", out objsObj) && objsObj is ArrayList) {
      foreach (object o in (ArrayList)objsObj) {
        var p = (ArrayList)o;
        v.AddObject((string)p[0], (string)p[1]);
      }
    }
    var results = new List<object>();
    object scriptsObj;
    if (!batch.TryGetValue("scripts", out scriptsObj) || !(scriptsObj is ArrayList)) return results;
    foreach (object o in (ArrayList)scriptsObj) {
      // Vijeo compiles source with an extra trailing newline (verified against the corpus).
      string src = ((string)o).Replace("\r\n", "\n").Replace("\n", "\r\n") + "\r\n";
      Validator.L(0, "=== " + src.Replace("\r\n", "\\n"));
      var sink = new Sink(); int cookie; cp.Advise(sink, out cookie);
      int o1, b1, b2; IntPtr s1, compiled, s3, s4;
      int hr = engine.Validate(src, 0, v, out o1, out s1, out compiled, out s3, out s4, out b1, out b2, 0);
      cp.Unadvise(cookie);
      var r = new Dictionary<string, object>();
      r["hresult"] = hr;
      r["compiled"] = hr == 0 && compiled != IntPtr.Zero && sink.Errors.Count == 0 ? Marshal.PtrToStringBSTR(compiled) : null;
      r["errors"] = sink.Errors; r["warnings"] = sink.Warnings;
      results.Add(r);
      foreach (var p in new[] { s1, compiled, s3, s4 }) if (p != IntPtr.Zero) Marshal.FreeBSTR(p);
    }
    return results;
  }

  static void InitEngine(out IScriptValidate engine, out System.Runtime.InteropServices.ComTypes.IConnectionPoint cp) {
    engine = (IScriptValidate)Activator.CreateInstance(Type.GetTypeFromCLSID(new Guid("79575a22-58cd-4980-890b-803e6b29ccea")));
    var cpc = (System.Runtime.InteropServices.ComTypes.IConnectionPointContainer)engine;
    var iid = typeof(IScriptValidateEvent).GUID;
    cpc.FindConnectionPoint(ref iid, out cp);
  }

  // One-shot mode (backwards-compatible with VIJEO_MCP_SCRIPT_IN).
  public static string Run(string inputPath, string mathXml) {
    var js = new JavaScriptSerializer { MaxJsonLength = int.MaxValue };
    var input = js.Deserialize<Dictionary<string, object>>(File.ReadAllText(inputPath));
    Dictionary<string, Dictionary<string, List<string>>> sigs;
    Dictionary<string, Dictionary<string, string>> fields;
    BuildTables(mathXml, out sigs, out fields);
    IScriptValidate engine; System.Runtime.InteropServices.ComTypes.IConnectionPoint cp;
    InitEngine(out engine, out cp);
    return js.Serialize(CompileOneBatch(engine, cp, sigs, fields, input));
  }

  // Persistent NDJSON server mode over stdin/stdout.
  public static void Serve(string mathXml) {
    Console.InputEncoding = new UTF8Encoding(false);
    Console.OutputEncoding = new UTF8Encoding(false);
    var js = new JavaScriptSerializer { MaxJsonLength = int.MaxValue };
    Dictionary<string, Dictionary<string, List<string>>> sigs;
    Dictionary<string, Dictionary<string, string>> fields;
    IScriptValidate engine; System.Runtime.InteropServices.ComTypes.IConnectionPoint cp;
    try {
      BuildTables(mathXml, out sigs, out fields);
      InitEngine(out engine, out cp);
    } catch (Exception ex) {
      var err = new Dictionary<string, object>();
      err["ready"] = false;
      err["error"] = ex.Message;
      Console.Out.WriteLine(js.Serialize(err));
      Console.Out.Flush();
      Environment.Exit(1);
      return;
    }
    Console.Out.WriteLine("{\"ready\":true}");
    Console.Out.Flush();
    string line;
    while ((line = Console.In.ReadLine()) != null) {
      line = line.TrimStart('\uFEFF').Trim();
      if (line.Length == 0) continue;
      var resp = new Dictionary<string, object>();
      try {
        var req = js.Deserialize<Dictionary<string, object>>(line);
        var batchesOut = new List<object>();
        object batchesObj;
        if (req != null && req.TryGetValue("batches", out batchesObj) && batchesObj is ArrayList) {
          foreach (object bObj in (ArrayList)batchesObj) {
            batchesOut.Add(CompileOneBatch(engine, cp, sigs, fields, (Dictionary<string, object>)bObj));
          }
        } else if (req != null) {
          batchesOut.Add(CompileOneBatch(engine, cp, sigs, fields, req));
        }
        resp["ok"] = true;
        resp["batches"] = batchesOut;
      } catch (Exception ex) {
        resp["ok"] = false;
        resp["error"] = ex.Message;
      }
      Console.Out.WriteLine(js.Serialize(resp));
      Console.Out.Flush();
    }
  }
}
'@

$bridgeDll = $env:VIJEO_MCP_BRIDGE_DLL
$loaded = $false
if (-not [string]::IsNullOrEmpty($bridgeDll)) {
  try {
    if (-not (Test-Path -LiteralPath $bridgeDll)) {
      $parent = Split-Path -Parent $bridgeDll
      if (-not [string]::IsNullOrEmpty($parent)) { $null = New-Item -ItemType Directory -Force -Path $parent }
      $tmpDll = "$bridgeDll.$PID.$([Guid]::NewGuid().ToString('N').Substring(0,8)).dll"
      Add-Type -TypeDefinition $cs -Language CSharp -ReferencedAssemblies System.Web.Extensions, System.Xml -OutputAssembly $tmpDll
      try {
        [IO.File]::Move($tmpDll, $bridgeDll)
      } catch {
        if (Test-Path -LiteralPath $tmpDll) { Remove-Item -LiteralPath $tmpDll -Force -ErrorAction SilentlyContinue }
      }
    }
    if (Test-Path -LiteralPath $bridgeDll) {
      $null = [Reflection.Assembly]::LoadFrom($bridgeDll)
      $loaded = $true
    }
  } catch {
    $loaded = $false
  }
}
if (-not $loaded) {
  Add-Type -TypeDefinition $cs -Language CSharp -ReferencedAssemblies System.Web.Extensions, System.Xml
}

if (-not [string]::IsNullOrEmpty($env:VIJEO_MCP_SCRIPT_IN)) {
  [Console]::OutputEncoding = New-Object Text.UTF8Encoding($false)
  [Console]::Out.Write([Compiler]::Run($env:VIJEO_MCP_SCRIPT_IN, $env:VIJEO_MCP_MATH_XML))
} else {
  [Compiler]::Serve($env:VIJEO_MCP_MATH_XML)
}
