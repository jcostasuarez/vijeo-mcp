# Persistent XSD validator using System.Xml (.NET, XSD 1.0) over NDJSON on stdin/stdout.
# Spawned by xsd.rs with -EncodedCommand. Caches the compiled XmlSchemaSet (and its in-memory fixes to public.xsd)
# by path + mtime + size, avoiding relaunching PowerShell and recompiling public.xsd on every call.
$ErrorActionPreference = 'Stop'
$utf8 = New-Object Text.UTF8Encoding($false)
[Console]::InputEncoding = $utf8
[Console]::OutputEncoding = $utf8
$XS = 'http://www.w3.org/2001/XMLSchema'
$schemaCache = @{}

function Get-CompiledSchema([string]$xsdPath) {
    $fi = New-Object IO.FileInfo($xsdPath)
    if (-not $fi.Exists) { throw "schema file does not exist: $xsdPath" }
    $key = "$($fi.FullName.ToLowerInvariant())|$($fi.LastWriteTimeUtc.Ticks)|$($fi.Length)"
    if ($schemaCache.ContainsKey($key)) { return $schemaCache[$key] }

    $doc = New-Object System.Xml.XmlDocument
    $doc.Load($xsdPath)
    $ns = New-Object System.Xml.XmlNamespaceManager $doc.NameTable
    $ns.AddNamespace('xs', $XS)
    $relaxed = New-Object System.Collections.ArrayList
    # public.xsd 6.3 has an xs:group inside xs:all (invalid in XSD 1.0): convert to a repeatable xs:choice.
    foreach ($all in @($doc.SelectNodes('//xs:all[xs:group]', $ns))) {
        $choice = $doc.CreateElement('xs', 'choice', $XS)
        $choice.SetAttribute('minOccurs', '0')
        $choice.SetAttribute('maxOccurs', 'unbounded')
        while ($all.FirstChild) { $choice.AppendChild($all.FirstChild) | Out-Null }
        $all.ParentNode.ReplaceChild($choice, $all) | Out-Null
        $null = $relaxed.Add('xs:all containing xs:group → repeatable xs:choice')
    }
    # Some types also declare the same attribute twice (DefinitionObjectID): keep only a single declaration.
    $groups = @{}
    foreach ($g in @($doc.SelectNodes('/xs:schema/xs:attributeGroup', $ns))) {
        $groups[$g.GetAttribute('name')] = @($g.SelectNodes('.//xs:attribute', $ns) | ForEach-Object { $_.GetAttribute('name') + $_.GetAttribute('ref') })
    }
    foreach ($ct in @($doc.SelectNodes('//xs:complexType | //xs:extension | //xs:restriction', $ns))) {
        $seen = @{}
        foreach ($c in @($ct.ChildNodes)) {
            if ($c.LocalName -eq 'attributeGroup') { foreach ($n in $groups[$c.GetAttribute('ref')]) { $seen[$n] = 1 } }
        }
        foreach ($c in @($ct.ChildNodes)) {
            if ($c.LocalName -ne 'attribute') { continue }
            $n = $c.GetAttribute('name') + $c.GetAttribute('ref')
            if ($seen[$n]) { $ct.RemoveChild($c) | Out-Null; $null = $relaxed.Add("attribute $n declared twice in a type") } else { $seen[$n] = 1 }
        }
    }
    $set = New-Object System.Xml.Schema.XmlSchemaSet
    $null = $set.Add([System.Xml.Schema.XmlSchema]::Read((New-Object System.Xml.XmlNodeReader $doc), $null))
    $set.Compile()
    $entry = @{ set = $set; relaxed = @($relaxed | Select-Object -Unique) }
    $schemaCache[$key] = $entry
    return $entry
}

function Invoke-Validate([string]$xmlPath, [string]$xsdPath, [int]$max) {
    $entry = Get-CompiledSchema $xsdPath
    $st = New-Object System.Xml.XmlReaderSettings
    $st.ValidationType = [System.Xml.ValidationType]::Schema
    $st.Schemas = $entry.set
    $st.DtdProcessing = [System.Xml.DtdProcessing]::Ignore
    $st.ValidationFlags = $st.ValidationFlags -bor [System.Xml.Schema.XmlSchemaValidationFlags]::ReportValidationWarnings
    $issues = New-Object System.Collections.ArrayList
    $groupsOut = [ordered]@{}
    $counts = @{ error = 0; warning = 0 }
    $st.add_ValidationEventHandler({
        param($s, $e)
        $sev = if ($e.Severity -eq [System.Xml.Schema.XmlSeverityType]::Warning) { 'warning' } else { 'error' }
        $counts[$sev]++
        $line = $e.Exception.LineNumber
        if ($issues.Count -lt $max) {
            $null = $issues.Add([ordered]@{ severity = $sev; line = $line; column = $e.Exception.LinePosition; message = $e.Message })
        }
        $key = "$sev|$($e.Message)"
        if ($groupsOut.Contains($key)) { $groupsOut[$key].count++ } else { $groupsOut[$key] = [ordered]@{ severity = $sev; message = $e.Message; count = 1; first_line = $line } }
    })
    $fatal = $null
    $r = [System.Xml.XmlReader]::Create($xmlPath, $st)
    try { while ($r.Read()) {} } catch { $ex = $_.Exception; if ($ex.InnerException) { $ex = $ex.InnerException }; $fatal = $ex.Message } finally { $r.Close() }
    return [ordered]@{
        ok = $true
        errors = $counts.error
        warnings = $counts.warning
        fatal = $fatal
        relaxed = @($entry.relaxed)
        issues = @($issues)
        summary = @($groupsOut.Values)
    }
}

[Console]::Out.WriteLine('{"ready":true}')
[Console]::Out.Flush()
while ($null -ne ($line = [Console]::In.ReadLine())) {
    $line = $line.TrimStart([char]0xFEFF).Trim()
    if ($line.Length -eq 0) { continue }
    try {
        $req = $line | ConvertFrom-Json
        $out = Invoke-Validate ([string]$req.xml) ([string]$req.xsd) ([int]$req.max)
    } catch {
        $ex = $_.Exception
        if ($ex.InnerException) { $ex = $ex.InnerException }
        $out = [ordered]@{ ok = $false; error = $ex.Message }
    }
    [Console]::Out.WriteLine(($out | ConvertTo-Json -Depth 5 -Compress))
    [Console]::Out.Flush()
}
