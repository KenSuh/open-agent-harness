"use strict";

const fs = require("node:fs");
const { posix: path, join: nativeJoin } = require("node:path");

const ROOT = "/__oah_snapshot__";
const LIB = "/__oah_typescript__";
const TYPESCRIPT = /\.(?:[cm]?ts|tsx)$/;
const DECLARATION = /\.d\.[cm]?ts$/;
const JAVASCRIPT = /\.(?:[cm]?js|jsx)$/;
const PACKAGE_NAME = /^(?:@[a-z0-9][a-z0-9._-]*\/)?[a-z0-9][a-z0-9._-]*$/;

function snapshotHost(ts, files, compilerDirectory) {
  const content = new Map();
  const directories = new Map();
  const packages = new Map();
  const duplicatePackages = new Set();

  function directory(name) {
    let entries = directories.get(name);
    if (!entries) {
      entries = { files: [], directories: [] };
      directories.set(name, entries);
      if (name !== ROOT) directory(path.dirname(name)).directories.push(path.basename(name));
    }
    return entries;
  }

  for (const [relative, text] of Object.entries(files)) {
    const absolute = ROOT + "/" + relative;
    const parent = path.dirname(absolute);
    content.set(absolute, text);
    directory(parent).files.push(path.basename(absolute));
    if (path.basename(absolute) !== "package.json") continue;
    const parsed = ts.parseConfigFileTextToJson(absolute, text);
    const name = parsed.config?.name;
    if (typeof name !== "string" || !PACKAGE_NAME.test(name)) continue;
    if (packages.has(name)) duplicatePackages.add(name);
    packages.set(name, parent);
  }

  const modules = ROOT + "/node_modules/";
  for (const name of packages.keys()) {
    if (duplicatePackages.has(name)) {
      packages.delete(name);
    } else {
      directory(modules + name);
    }
  }

  function realpath(file) {
    const normalized = path.resolve(ROOT, file);
    if (!normalized.startsWith(modules)) return normalized;
    const parts = normalized.slice(modules.length).split("/");
    const nameLength = parts[0].startsWith("@") ? 2 : 1;
    const pkg = packages.get(parts.slice(0, nameLength).join("/"));
    return pkg ? path.join(pkg, ...parts.slice(nameLength)) : normalized;
  }

  function relative(file) {
    const candidate = realpath(file);
    return candidate.startsWith(ROOT + "/") ? candidate.slice(ROOT.length + 1) : undefined;
  }

  function libPath(file) {
    if (path.dirname(file) !== LIB || !/^lib(?:\.[a-z0-9]+)*\.d\.ts$/.test(path.basename(file))) return;
    const candidate = nativeJoin(compilerDirectory, path.basename(file));
    try {
      if (fs.lstatSync(candidate).isFile()) return candidate;
    } catch (error) {
      if (error.code !== "ENOENT" && error.code !== "ENOTDIR") throw error;
    }
  }

  function readFile(file) {
    const canonical = realpath(file);
    const text = content.get(canonical);
    if (text !== undefined) return text;
    const library = libPath(canonical);
    return library ? fs.readFileSync(library, "utf8") : undefined;
  }

  function fileExists(file) {
    const canonical = realpath(file);
    return content.has(canonical) || Boolean(libPath(canonical));
  }

  const entriesFor = (dir) => directories.get(realpath(dir)) ?? { files: [], directories: [] };
  const getCurrentDirectory = () => ROOT;
  const useCaseSensitiveFileNames = () => true;
  const directoryExists = (dir) => realpath(dir) === LIB || directories.has(realpath(dir));
  const getDirectories = (dir) => entriesFor(dir).directories;
  const readDirectory = (dir, extensions, excludes, includes, depth) =>
    ts.matchFiles(dir, extensions, [...(excludes ?? []), "**/node_modules/**"], includes, true, ROOT, depth,
      entriesFor, realpath);
  const host = { getCurrentDirectory, directoryExists, fileExists, getDirectories, readFile, realpath };

  function compiler(options) {
    return {
      ...host,
      getCanonicalFileName: realpath,
      getDefaultLibFileName: () => LIB + "/" + ts.getDefaultLibFileName(options),
      getDefaultLibLocation: () => LIB,
      getNewLine: () => "\n",
      getSourceFile(file, languageVersion) {
        const text = readFile(file);
        return text === undefined ? undefined : ts.createSourceFile(realpath(file), text, languageVersion, true);
      },
      useCaseSensitiveFileNames,
      useSourceOfProjectReferenceRedirect: () => true,
      writeFile: () => { throw new Error("The call-site query cannot emit files"); },
    };
  }

  return {
    paths: [...content.keys()],
    config: { ...host, useCaseSensitiveFileNames: true, readDirectory },
    compiler,
    relative,
    realpath,
  };
}

function programs(ts, snapshot, report) {
  const configured = new Map();
  const covered = new Set();
  const cache = new Map();

  function load(file) {
    if (configured.has(file)) return;
    configured.set(file, undefined);
    const config = ts.getParsedCommandLineOfConfigFile(file, {}, {
      ...snapshot.config,
      onUnRecoverableConfigFileDiagnostic: (diagnostic) => report(diagnostic, "config", file),
    }, cache);
    if (!config) return;
    configured.set(file, config);
    for (const diagnostic of config.errors) report(diagnostic, "config", file);
    for (const root of config.fileNames) covered.add(snapshot.realpath(root));
    for (const reference of config.projectReferences ?? []) load(ts.resolveProjectReferencePath(reference));
  }

  for (const file of snapshot.paths.filter((file) => path.basename(file) === "tsconfig.json")) load(file);

  const fallback = {
    target: ts.ScriptTarget.ESNext,
    module: ts.ModuleKind.ESNext,
    moduleResolution: ts.ModuleResolutionKind.Bundler,
    jsx: ts.JsxEmit.Preserve,
  };
  const extra = new Map();
  for (const file of snapshot.paths) {
    if (!TYPESCRIPT.test(file) || covered.has(file)) continue;
    let directory = path.dirname(file);
    let config;
    while (directory.startsWith(ROOT)) {
      config = configured.get(directory + "/tsconfig.json");
      if (config) break;
      directory = path.dirname(directory);
    }
    const context = config ?? fallback;
    const roots = extra.get(context) ?? [];
    roots.push(file);
    extra.set(context, roots);
  }

  function create(rootNames, baseOptions, projectReferences) {
    const options = {
      ...baseOptions, noEmit: true, isolatedDeclarations: false, noCheck: false,
      allowJs: true, checkJs: false, plugins: [],
    };
    const host = {
      ...snapshot.compiler(options),
      getParsedCommandLine: (file) => configured.get(file),
    };
    return ts.createProgram({ rootNames, options, projectReferences, host });
  }

  const projects = [];
  for (const config of configured.values()) {
    if (config?.fileNames.length) projects.push(create(config.fileNames, config.options, config.projectReferences));
  }
  for (const [context, roots] of extra) {
    projects.push(create(roots, context.options ?? context, context.projectReferences));
  }
  return projects;
}

module.exports = { ROOT, TYPESCRIPT, DECLARATION, JAVASCRIPT, snapshotHost, programs };
