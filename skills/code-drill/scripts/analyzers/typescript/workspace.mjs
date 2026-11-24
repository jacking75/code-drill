import fs from "node:fs";
import path from "node:path";
import { createRequire } from "node:module";
import { fileURLToPath } from "node:url";

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);

const EXCLUDED_DIRS = new Set([
  "node_modules",
  ".git",
  "dist",
  "build",
  "out",
  ".next",
  ".nuxt",
  "coverage",
  ".code-drill",
  ".turbo",
  ".cache",
  "bin",
  "obj",
  ".vs",
  ".idea",
]);

const TS_EXTENSIONS = [".ts", ".tsx", ".mts", ".cts"];

/**
 * Dynamically resolves the `typescript` compiler API module.
 * Checks analyzer's own node_modules first, then falls back to target workspace if available.
 */
export async function loadTypeScriptApi(fallbackDir = process.cwd()) {
  try {
    const mod = await import("typescript");
    return mod.default ?? mod;
  } catch {
    const req = createRequire(path.join(path.resolve(fallbackDir), "__placeholder__.js"));
    return req("typescript");
  }
}

export function normalizePath(p) {
  const resolved = path.resolve(p).replace(/\\/g, "/");
  return process.platform === "win32" ? resolved.toLowerCase() : resolved;
}

export function toForwardSlashes(p) {
  return path.resolve(p).replace(/\\/g, "/");
}

function isSupportedSourceFile(filePath) {
  const lower = filePath.toLowerCase();
  if (lower.endsWith(".d.ts") || lower.endsWith(".d.mts") || lower.endsWith(".d.cts")) {
    return false;
  }
  return TS_EXTENSIONS.some((ext) => lower.endsWith(ext));
}

function enumerateFilesFiltered(rootDir, predicate) {
  const results = [];
  const stack = [path.resolve(rootDir)];

  while (stack.length > 0) {
    const current = stack.pop();
    let entries;
    try {
      entries = fs.readdirSync(current, { withFileTypes: true });
    } catch {
      continue;
    }

    for (const entry of entries) {
      const fullPath = path.join(current, entry.name);
      if (entry.isDirectory()) {
        if (!EXCLUDED_DIRS.has(entry.name)) {
          stack.push(fullPath);
        }
      } else if (entry.isFile()) {
        if (predicate(fullPath, entry.name)) {
          results.push(fullPath);
        }
      }
    }
  }

  return results.sort();
}

function findNearestTsConfig(startDir) {
  let cur = path.resolve(startDir);
  while (cur && fs.existsSync(cur)) {
    const candidate = path.join(cur, "tsconfig.json");
    if (fs.existsSync(candidate) && fs.statSync(candidate).isFile()) {
      return candidate;
    }
    const parent = path.dirname(cur);
    if (parent === cur) break;
    cur = parent;
  }
  return null;
}

function collectTransitiveTsConfigs(ts, initialConfigs) {
  const visited = new Set();
  const parsedConfigs = [];
  const queue = initialConfigs.map((c) => path.resolve(c));

  while (queue.length > 0) {
    const cfgPath = queue.shift();
    const norm = normalizePath(cfgPath);
    if (visited.has(norm) || !fs.existsSync(cfgPath)) continue;
    visited.add(norm);

    const cfgDir = path.dirname(cfgPath);
    const readResult = ts.readConfigFile(cfgPath, ts.sys.readFile);
    if (readResult.error) continue;

    const parsed = ts.parseJsonConfigFileContent(readResult.config, ts.sys, cfgDir, undefined, cfgPath);
    parsedConfigs.push({
      configPath: cfgPath,
      configDir: cfgDir,
      normDir: normalizePath(cfgDir),
      options: parsed.options,
      fileNames: parsed.fileNames || [],
    });

    if (Array.isArray(parsed.projectReferences)) {
      for (const ref of parsed.projectReferences) {
        if (!ref.path) continue;
        let refTarget = path.resolve(cfgDir, ref.path);
        if (fs.existsSync(refTarget) && fs.statSync(refTarget).isDirectory()) {
          refTarget = path.join(refTarget, "tsconfig.json");
        }
        if (fs.existsSync(refTarget)) {
          queue.push(refTarget);
        }
      }
    }
  }

  // Sort deepest config directories first for nearest-tsconfig lookup per source file
  parsedConfigs.sort((a, b) => b.normDir.length - a.normDir.length);
  return parsedConfigs;
}

function findCommonRoot(pathsList, fallbackDir) {
  if (pathsList.length === 0) return fallbackDir;
  let current = path.resolve(pathsList[0]);
  if (fs.existsSync(current) && fs.statSync(current).isFile()) {
    current = path.dirname(current);
  }

  for (let i = 1; i < pathsList.length; i++) {
    let dir = path.resolve(pathsList[i]);
    if (fs.existsSync(dir) && fs.statSync(dir).isFile()) {
      dir = path.dirname(dir);
    }
    while (current) {
      const normCur = normalizePath(current).replace(/\/$/, "") + "/";
      const normDir = normalizePath(dir).replace(/\/$/, "") + "/";
      if (normDir.startsWith(normCur)) break;
      const parent = path.dirname(current);
      if (parent === current) break;
      current = parent;
    }
  }
  return current || fallbackDir;
}

export async function loadWorkspace(targetPath) {
  const fullTarget = path.resolve(targetPath);
  if (!fs.existsSync(fullTarget)) {
    throw new Error(`Target path not found: ${targetPath}`);
  }

  const stat = fs.statSync(fullTarget);
  const initialDir = stat.isDirectory() ? fullTarget : path.dirname(fullTarget);
  const ts = await loadTypeScriptApi(initialDir);

  let rootDir = initialDir;
  let seedTsConfigs = [];
  let explicitFiles = [];

  if (stat.isFile()) {
    const baseName = path.basename(fullTarget).toLowerCase();
    if (baseName.startsWith("tsconfig") && baseName.endsWith(".json")) {
      seedTsConfigs.push(fullTarget);
    } else if (baseName === "package.json") {
      seedTsConfigs = enumerateFilesFiltered(initialDir, (_fp, name) => name === "tsconfig.json");
    } else if (isSupportedSourceFile(fullTarget)) {
      const nearest = findNearestTsConfig(initialDir);
      if (nearest) {
        seedTsConfigs.push(nearest);
        rootDir = path.dirname(nearest);
      } else {
        explicitFiles = enumerateFilesFiltered(initialDir, (fp) => isSupportedSourceFile(fp));
      }
    }
  } else {
    seedTsConfigs = enumerateFilesFiltered(fullTarget, (_fp, name) => name === "tsconfig.json");
  }

  const parsedConfigs = collectTransitiveTsConfigs(ts, seedTsConfigs);
  if (stat.isFile() && parsedConfigs.length > 0) {
    rootDir = findCommonRoot(
      parsedConfigs.map((c) => c.configDir),
      rootDir
    );
  }

  const fileSetByNorm = new Map();
  const addSourceCandidate = (fp) => {
    if (!isSupportedSourceFile(fp)) return;
    const norm = normalizePath(fp);
    if (!fileSetByNorm.has(norm) && fs.existsSync(fp)) {
      fileSetByNorm.set(norm, path.resolve(fp));
    }
  };

  for (const cfg of parsedConfigs) {
    for (const fn of cfg.fileNames) {
      addSourceCandidate(fn);
    }
  }
  for (const fn of explicitFiles) {
    addSourceCandidate(fn);
  }

  // Also scan directory for any .ts/.tsx files if tsconfig had empty `files: []` (solution-style) or no tsconfig existed
  if (fileSetByNorm.size === 0 || stat.isDirectory()) {
    const scanned = enumerateFilesFiltered(rootDir, (fp) => isSupportedSourceFile(fp));
    for (const fn of scanned) {
      addSourceCandidate(fn);
    }
  }

  const rootNames = Array.from(fileSetByNorm.values());

  // Build merged compiler options while preserving per-package path aliases via custom CompilerHost
  const primaryOpts = parsedConfigs.length > 0 ? parsedConfigs[parsedConfigs.length - 1].options : {};
  const compilerOptions = {
    ...primaryOpts,
    target: primaryOpts.target ?? ts.ScriptTarget.Latest,
    module: primaryOpts.module ?? ts.ModuleKind.ESNext,
    moduleResolution: primaryOpts.moduleResolution ?? ts.ModuleResolutionKind.Bundler,
    jsx: primaryOpts.jsx ?? ts.JsxEmit.Preserve,
    experimentalDecorators: true,
    emitDecoratorMetadata: true,
    allowSyntheticDefaultImports: true,
    esModuleInterop: true,
    skipLibCheck: true,
    noEmit: true,
    allowJs: false,
  };

  const baseHost = ts.createCompilerHost(compilerOptions, true);
  const moduleCache = ts.createModuleResolutionCache(rootDir, (s) => baseHost.getCanonicalFileName(s), compilerOptions);

  const findOptionsForFile = (containingFile) => {
    const normContaining = normalizePath(containingFile);
    for (const cfg of parsedConfigs) {
      const prefix = cfg.normDir.endsWith("/") ? cfg.normDir : cfg.normDir + "/";
      if (normContaining.startsWith(prefix)) {
        return {
          ...compilerOptions,
          baseUrl: cfg.options.baseUrl ?? compilerOptions.baseUrl,
          paths: cfg.options.paths ?? compilerOptions.paths,
          pathsBasePath: cfg.options.pathsBasePath ?? cfg.configDir,
        };
      }
    }
    return compilerOptions;
  };

  baseHost.resolveModuleNames = (moduleNames, containingFile, _reusedNames, redirectedReference) => {
    const effectiveOpts = findOptionsForFile(containingFile);
    return moduleNames.map((modName) => {
      const res = ts.resolveModuleName(modName, containingFile, effectiveOpts, baseHost, moduleCache, redirectedReference);
      if (res.resolvedModule) return res.resolvedModule;
      // Fallback with Bundler resolution for `.js` -> `.ts` ESM imports when project tsconfig uses Classic/Node10
      const fallbackOpts = { ...effectiveOpts, moduleResolution: ts.ModuleResolutionKind.Bundler };
      const fallbackRes = ts.resolveModuleName(modName, containingFile, fallbackOpts, baseHost);
      return fallbackRes.resolvedModule;
    });
  };

  if (typeof baseHost.resolveModuleNameLiterals === "function") {
    baseHost.resolveModuleNameLiterals = (moduleLiterals, containingFile, redirectedReference) => {
      const effectiveOpts = findOptionsForFile(containingFile);
      return moduleLiterals.map((lit) => {
        const modName = lit.text;
        const res = ts.resolveModuleName(modName, containingFile, effectiveOpts, baseHost, moduleCache, redirectedReference);
        if (res.resolvedModule) return res;
        const fallbackOpts = { ...effectiveOpts, moduleResolution: ts.ModuleResolutionKind.Bundler };
        return ts.resolveModuleName(modName, containingFile, fallbackOpts, baseHost);
      });
    };
  }

  const program = ts.createProgram({
    rootNames,
    options: compilerOptions,
    host: baseHost,
  });
  const checker = program.getTypeChecker();

  const workspaceNormPaths = new Set(fileSetByNorm.keys());
  const workspaceSourceFiles = [];
  for (const sf of program.getSourceFiles()) {
    if (sf.isDeclarationFile) continue;
    const normSf = normalizePath(sf.fileName);
    if (workspaceNormPaths.has(normSf) || normSf.startsWith(normalizePath(rootDir).replace(/\/$/, "") + "/")) {
      if (!normSf.includes("/node_modules/")) {
        workspaceNormPaths.add(normSf);
        workspaceSourceFiles.push(sf);
      }
    }
  }

  const ctx = new WorkspaceContext(ts, rootDir, program, checker, workspaceSourceFiles, workspaceNormPaths);
  ctx.indexWorkspaceDeclarations();
  return ctx;
}

export class WorkspaceContext {
  constructor(ts, rootPath, program, checker, workspaceSourceFiles, workspaceNormPaths) {
    this.ts = ts;
    this.rootPath = path.resolve(rootPath);
    this.program = program;
    this.checker = checker;
    this.workspaceSourceFiles = workspaceSourceFiles;
    this.workspaceNormPaths = workspaceNormPaths;

    this.allClasses = [];
    this.allInterfaces = [];
    this.allTypeAliases = [];
    this.allEnums = [];
    this.allNamespaces = [];
    this.allFunctions = []; // Top-level or namespace FunctionDeclarations & VariableDeclarations with function initializers
    this.allObjectLiterals = []; // ObjectLiteralExpressions with methods/function properties

    this.classesByMemberName = new Map();
    this.objectLiteralsByMemberName = new Map();
  }

  isInWorkspaceFile(fileName) {
    if (!fileName) return false;
    return this.workspaceNormPaths.has(normalizePath(fileName));
  }

  isInWorkspaceNode(node) {
    if (!node) return false;
    const sf = node.getSourceFile?.();
    if (!sf || sf.isDeclarationFile) return false;
    return this.isInWorkspaceFile(sf.fileName);
  }

  isInWorkspaceSymbol(symbol) {
    if (!symbol) return false;
    const decls = symbol.getDeclarations?.() || [];
    return decls.some((d) => this.isInWorkspaceNode(d));
  }

  getRelativePath(filePath) {
    try {
      const rel = path.relative(this.rootPath, path.resolve(filePath)).replace(/\\/g, "/");
      return rel.startsWith("..") ? toForwardSlashes(filePath) : rel;
    } catch {
      return toForwardSlashes(filePath);
    }
  }

  getModuleDisplayName(sf) {
    const rel = this.getRelativePath(sf.fileName);
    return rel.replace(/\.(tsx|ts|mts|cts)$/i, "");
  }

  indexWorkspaceDeclarations() {
    const { ts } = this;

    const addClassMemberKey = (name, clsNode) => {
      if (!name) return;
      let list = this.classesByMemberName.get(name);
      if (!list) {
        list = [];
        this.classesByMemberName.set(name, list);
      }
      if (!list.includes(clsNode)) list.push(clsNode);
    };

    const addObjMemberKey = (name, objInfo) => {
      if (!name) return;
      let list = this.objectLiteralsByMemberName.get(name);
      if (!list) {
        list = [];
        this.objectLiteralsByMemberName.set(name, list);
      }
      if (!list.includes(objInfo)) list.push(objInfo);
    };

    const visit = (node, insideExecutable) => {
      if (ts.isClassDeclaration(node) || ts.isClassExpression(node)) {
        this.allClasses.push(node);
        for (const member of node.members) {
          const mName = this.getPropertyOrMethodName(member);
          if (mName) addClassMemberKey(mName, node);
        }
        ts.forEachChild(node, (child) => visit(child, false));
        return;
      }

      if (ts.isInterfaceDeclaration(node)) {
        this.allInterfaces.push(node);
        ts.forEachChild(node, (child) => visit(child, insideExecutable));
        return;
      }

      if (ts.isTypeAliasDeclaration(node)) {
        this.allTypeAliases.push(node);
        ts.forEachChild(node, (child) => visit(child, insideExecutable));
        return;
      }

      if (ts.isEnumDeclaration(node)) {
        this.allEnums.push(node);
        return;
      }

      if (ts.isModuleDeclaration(node) && ts.isIdentifier(node.name)) {
        this.allNamespaces.push(node);
        ts.forEachChild(node, (child) => visit(child, false));
        return;
      }

      if (ts.isFunctionDeclaration(node) && node.body) {
        if (!insideExecutable && node.name) {
          this.allFunctions.push(node);
        }
        ts.forEachChild(node, (child) => visit(child, true));
        return;
      }

      if (ts.isMethodDeclaration(node) || ts.isConstructorDeclaration(node) || ts.isGetAccessorDeclaration(node) || ts.isSetAccessorDeclaration(node)) {
        ts.forEachChild(node, (child) => visit(child, true));
        return;
      }

      if (ts.isVariableDeclaration(node) && ts.isIdentifier(node.name) && node.initializer) {
        const unwrappedFn = this.unwrapFunctionInitializer(node.initializer);
        if (unwrappedFn && !insideExecutable) {
          this.allFunctions.push(node);
          ts.forEachChild(node, (child) => visit(child, true));
          return;
        }
      }

      if (ts.isObjectLiteralExpression(node)) {
        const callableProps = [];
        for (const prop of node.properties) {
          if (ts.isMethodDeclaration(prop) && prop.body) {
            const pName = this.getPropertyOrMethodName(prop);
            if (pName) callableProps.push({ name: pName, node: prop });
          } else if (ts.isPropertyAssignment(prop) && this.unwrapFunctionInitializer(prop.initializer)) {
            const pName = this.getPropertyOrMethodName(prop);
            if (pName) callableProps.push({ name: pName, node: prop });
          } else if (ts.isGetAccessorDeclaration(prop) && prop.body) {
            const pName = this.getPropertyOrMethodName(prop);
            if (pName) callableProps.push({ name: pName, node: prop });
          }
        }
        if (callableProps.length > 0) {
          const ownerName = this.inferObjectLiteralName(node);
          const objInfo = { node, ownerName, callableProps };
          this.allObjectLiterals.push(objInfo);
          for (const cp of callableProps) {
            addObjMemberKey(cp.name, objInfo);
          }
        }
      }

      if (ts.isArrowFunction(node) || ts.isFunctionExpression(node)) {
        ts.forEachChild(node, (child) => visit(child, true));
        return;
      }

      ts.forEachChild(node, (child) => visit(child, insideExecutable));
    };

    for (const sf of this.workspaceSourceFiles) {
      visit(sf, false);
    }
  }

  unwrapFunctionInitializer(expr) {
    const { ts } = this;
    if (!expr) return null;
    let cur = expr;
    while (ts.isParenthesizedExpression(cur) || ts.isAsExpression(cur) || ts.isSatisfiesExpression?.(cur) || ts.isNonNullExpression(cur)) {
      cur = cur.expression;
    }
    if (ts.isArrowFunction(cur) || ts.isFunctionExpression(cur)) {
      return cur;
    }
    // Support React.memo((props) => ...) / forwardRef((props, ref) => ...) wrappers
    if (ts.isCallExpression(cur) && cur.arguments.length >= 1) {
      const firstArg = cur.arguments[0];
      if (ts.isArrowFunction(firstArg) || ts.isFunctionExpression(firstArg)) {
        const calleeText = cur.expression.getText(cur.getSourceFile());
        if (/(?:^|\.)(memo|forwardRef|observer| createSelector)$/i.test(calleeText.replace(/\s+/g, ""))) {
          return firstArg;
        }
      }
    }
    return null;
  }

  inferObjectLiteralName(objLit) {
    const { ts } = this;
    let p = objLit.parent;
    while (p && (ts.isParenthesizedExpression(p) || ts.isAsExpression(p) || ts.isSatisfiesExpression?.(p))) {
      p = p.parent;
    }
    if (p && ts.isVariableDeclaration(p) && ts.isIdentifier(p.name)) {
      return p.name.text;
    }
    if (p && ts.isBinaryExpression(p) && p.operatorToken.kind === ts.SyntaxKind.EqualsToken) {
      return p.left.getText(objLit.getSourceFile()).trim();
    }
    if (p && ts.isExportAssignment(p)) {
      return path.basename(objLit.getSourceFile().fileName).replace(/\..+$/, "");
    }
    const sf = objLit.getSourceFile();
    const line = sf.getLineAndCharacterOfPosition(objLit.getStart(sf)).line + 1;
    return `object@${line}`;
  }

  getPropertyOrMethodName(memberNode) {
    const { ts } = this;
    const nameNode = memberNode?.name;
    if (!nameNode) return null;
    if (ts.isIdentifier(nameNode) || ts.isPrivateIdentifier(nameNode) || ts.isStringLiteral(nameNode) || ts.isNumericLiteral(nameNode)) {
      return nameNode.text;
    }
    return null;
  }
}
