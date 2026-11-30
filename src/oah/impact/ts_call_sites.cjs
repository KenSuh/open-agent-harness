"use strict";

const fs = require("node:fs");
const path = require("node:path");
const { ROOT, TYPESCRIPT, DECLARATION, JAVASCRIPT, snapshotHost, programs } = require("./ts_project_host.cjs");

const definitionsLimit = 40;
const diagnosticLimit = 1_000;

function position(source, offset, snapshot) {
  const { line, character } = source.getLineAndCharacterOfPosition(offset);
  return { path: snapshot.relative(source.fileName), line: line + 1, column: character + 1 };
}

function identity(node, snapshot) {
  const source = node.getSourceFile();
  return JSON.stringify([snapshot.relative(source.fileName), node.getStart(source)]);
}

function walk(ts, root, visit) {
  function next(node) {
    visit(node);
    ts.forEachChild(node, next);
  }
  next(root);
}

function implementation(ts, node) {
  if (ts.isFunctionDeclaration(node)) return Boolean(node.body);
  return ts.isVariableDeclaration(node) && (node.parent.flags & ts.NodeFlags.Const) !== 0
    && node.initializer !== undefined
    && (ts.isArrowFunction(node.initializer) || ts.isFunctionExpression(node.initializer));
}

function unwrap(ts, node) {
  while (
    ts.isParenthesizedExpression(node) || ts.isNonNullExpression(node)
    || ts.isAsExpression(node) || ts.isTypeAssertionExpression(node)
    || ts.isSatisfiesExpression(node) || ts.isExpressionWithTypeArguments(node)
  ) node = node.expression;
  return node;
}

function destructuredImport(ts, checker, binding) {
  if (binding.dotDotDotToken || binding.initializer || !ts.isObjectBindingPattern(binding.parent)) return;
  const variable = binding.parent.parent;
  if (!ts.isVariableDeclaration(variable) || !(variable.parent.flags & ts.NodeFlags.Const)) return;
  const initializer = variable.initializer && unwrap(ts, variable.initializer);
  if (!initializer || !ts.isAwaitExpression(initializer)) return;
  const expression = unwrap(ts, initializer.expression);
  if (
    !ts.isCallExpression(expression) || expression.expression.kind !== ts.SyntaxKind.ImportKeyword
    || expression.arguments.length !== 1 || !ts.isStringLiteralLike(expression.arguments[0])
  ) return;
  const key = binding.propertyName ?? binding.name;
  if (ts.isIdentifier(key) || ts.isStringLiteralLike(key)) {
    return checker.getPropertyOfType(checker.getTypeAtLocation(initializer), key.text);
  }
}

function calledSymbol(ts, checker, expression) {
  const callee = unwrap(ts, expression);
  let symbol;
  if (ts.isIdentifier(callee)) {
    symbol = checker.getSymbolAtLocation(callee);
    const binding = symbol?.valueDeclaration;
    if (binding && ts.isBindingElement(binding)) symbol = destructuredImport(ts, checker, binding);
  } else if (ts.isPropertyAccessExpression(callee)) {
    symbol = checker.getSymbolAtLocation(callee.name);
  } else if (ts.isElementAccessExpression(callee) && ts.isStringLiteralLike(callee.argumentExpression)) {
    symbol = checker.getPropertyOfType(checker.getTypeAtLocation(callee.expression), callee.argumentExpression.text);
  }
  if (symbol && (symbol.flags & ts.SymbolFlags.Alias)) return checker.getAliasedSymbol(symbol);
  return symbol;
}

function readAnalysis(ts, payload, compilerDirectory) {
  const snapshot = snapshotHost(ts, payload.files, compilerDirectory);
  const target = ROOT + "/" + payload.definition;
  const definitions = new Map();
  const calls = new Map();
  const diagnostics = new Map(payload.diagnostics.map((row, index) => [index, row]));
  const sourceText = snapshot.config.readFile(target);

  function addDiagnostic(item) {
    diagnostics.set(JSON.stringify(item), item);
  }

  function report(diagnostic, reason, context) {
    if (diagnostic.category !== ts.DiagnosticCategory.Error) return;
    const location = diagnostic.file && diagnostic.start !== undefined
      ? position(diagnostic.file, diagnostic.start, snapshot)
      : { path: snapshot.relative(context ?? target) };
    addDiagnostic({ ...location, reason, code: diagnostic.code });
  }

  const base = () => ({
    typescript_version: ts.version,
    definitions: [...definitions.values()].slice(0, definitionsLimit),
    diagnostic_count: diagnostics.size,
    diagnostics: [...diagnostics.values()].slice(0, diagnosticLimit),
  });
  const empty = (state) => ({ ...base(), state, calls: [], total_calls: 0, total_files: 0 });
  if (sourceText === undefined) {
    return empty(payload.diagnostics.some(({ path }) => path === payload.definition) ? "incomplete" : "not-found");
  }

  const declarationSource = ts.createSourceFile(target, sourceText, ts.ScriptTarget.Latest, true);
  for (const diagnostic of declarationSource.parseDiagnostics) report(diagnostic, "syntax", target);
  walk(ts, declarationSource, (node) => {
    if (implementation(ts, node) && node.name && ts.isIdentifier(node.name) && node.name.text === payload.name) {
      definitions.set(identity(node, snapshot), position(declarationSource, node.name.getStart(declarationSource), snapshot));
    }
  });
  if (!definitions.size) return empty(declarationSource.parseDiagnostics.length ? "incomplete" : "not-found");
  if (definitions.size > 1) return empty("ambiguous");

  for (const program of programs(ts, snapshot, report)) {
    const checker = program.getTypeChecker();
    const context = program.getCompilerOptions().configFilePath;
    for (const diagnostic of [...program.getGlobalDiagnostics(), ...program.getOptionsDiagnostics()]) {
      report(diagnostic, "config", context);
    }
    for (const source of program.getSourceFiles()) {
      const relative = snapshot.relative(source.fileName);
      if (!relative || (!TYPESCRIPT.test(relative) && !JAVASCRIPT.test(relative))) continue;
      for (const diagnostic of program.getSyntacticDiagnostics(source)) report(diagnostic, "syntax", context);
      for (const diagnostic of program.getSemanticDiagnostics(source)) report(diagnostic, "type-check", context);
      for (const specifier of source.imports) {
        if (program.getResolvedModuleFromModuleSpecifier(specifier, source)?.resolvedModule) continue;
        const location = specifier.pos < 0 ? { path: relative } : position(source, specifier.getStart(source), snapshot);
        addDiagnostic({ ...location, reason: "unresolved-module" });
      }
      if (!TYPESCRIPT.test(relative) || DECLARATION.test(relative)) continue;
      walk(ts, source, (node) => {
        if (!ts.isCallExpression(node)) return;
        const symbol = calledSymbol(ts, checker, node.expression);
        const bound = symbol?.declarations?.filter((declaration) => implementation(ts, declaration)) ?? [];
        if (bound.length === 1 && definitions.has(identity(bound[0], snapshot))) {
          const location = position(source, node.expression.getStart(source), snapshot);
          calls.set(JSON.stringify(location), { ...location, evidence: "typescript-symbol" });
        }
      });
    }
  }

  const ordered = [...calls.values()].sort((a, b) =>
    (a.path < b.path ? -1 : a.path > b.path ? 1 : 0) || a.line - b.line || a.column - b.column
  );
  return {
    ...base(),
    state: diagnostics.size ? "incomplete" : "ok",
    calls: payload.top ? ordered.slice(0, payload.top) : ordered,
    total_calls: calls.size,
    total_files: new Set(ordered.map(({ path: file }) => file)).size,
  };
}

const compiler = process.argv[2];
const ts = require(compiler);
const payload = JSON.parse(fs.readFileSync(0, "utf8"));
process.stdout.write(JSON.stringify(readAnalysis(ts, payload, path.dirname(compiler))));
