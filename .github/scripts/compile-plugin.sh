#!/usr/bin/env bash
# Compile an Oxide/Carbon plugin (.cs) against the reference assemblies produced by
# fetch-plugin-refs.sh. This is a compile gate only; it does not run the plugin.
#
#   compile-plugin.sh <refs-dir> <plugin.cs>
#
# Environment: PLUGIN_LANGVERSION (default 7.3: the conservative floor of what Oxide's
# in-server Roslyn accepts; raise it only after confirming Oxide/Carbon support it),
# PLUGIN_TFM (default net48).
set -euo pipefail

REFS="${1:?usage: compile-plugin.sh <refs-dir> <plugin.cs>}"
PLUGIN="${2:?usage: compile-plugin.sh <refs-dir> <plugin.cs>}"
LANGVERSION="${PLUGIN_LANGVERSION:-7.3}"
TFM="${PLUGIN_TFM:-net48}"

REFS="$(cd "$REFS/managed" && pwd)"
PLUGIN="$(cd "$(dirname "$PLUGIN")" && pwd)/$(basename "$PLUGIN")"
[ -f "$REFS/Oxide.Core.dll" ] || {
  echo "Oxide.Core.dll not found in $REFS" >&2
  exit 1
}

WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

cat >"$WORK/PluginCheck.csproj" <<XML
<Project Sdk="Microsoft.NET.Sdk">
  <PropertyGroup>
    <TargetFramework>${TFM}</TargetFramework>
    <LangVersion>${LANGVERSION}</LangVersion>
    <OutputType>Library</OutputType>
    <AssemblyName>CSLTelemetry</AssemblyName>
    <EnableDefaultCompileItems>false</EnableDefaultCompileItems>
    <GenerateAssemblyInfo>false</GenerateAssemblyInfo>
    <ImplicitUsings>disable</ImplicitUsings>
    <Nullable>disable</Nullable>
    <TreatWarningsAsErrors>false</TreatWarningsAsErrors>
    <RefDir>${REFS}</RefDir>
  </PropertyGroup>
  <ItemGroup>
    <Compile Include="${PLUGIN}" />
    <PackageReference Include="Microsoft.NETFramework.ReferenceAssemblies" Version="1.0.3" PrivateAssets="all" />
    <Reference Include="\$(RefDir)/Assembly-CSharp*.dll;\$(RefDir)/Oxide.*.dll;\$(RefDir)/UnityEngine*.dll;\$(RefDir)/Unity.*.dll;\$(RefDir)/Facepunch*.dll;\$(RefDir)/Rust.*.dll;\$(RefDir)/Newtonsoft.Json.dll">
      <Private>false</Private>
    </Reference>
  </ItemGroup>
</Project>
XML

dotnet build "$WORK/PluginCheck.csproj" -c Release --nologo -v minimal -o "$WORK/out"
echo "plugin compiled: $PLUGIN"
