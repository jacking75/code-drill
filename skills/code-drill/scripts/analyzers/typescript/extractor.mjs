const ARRAY_OR_PROMISE_HOF = new Set([
  "forEach",
  "map",
  "flatMap",
  "filter",
  "find",
  "findIndex",
  "some",
  "every",
  "reduce",
  "reduceRight",
  "then",
  "catch",
  "finally",
]);

export class CallExtractor {
  constructor(ctx, resolver) {
    this.ctx = ctx;
    this.ts = ctx.ts;
    this.checker = ctx.checker;
    this.resolver = resolver;
  }

  // =========================================================================
  // 1. Symbol Search (`search` command)
  // =========================================================================

  searchSymbols(query = "*", kindFilter = "all", limit = 60) {
    const { ts } = this;
    const q = (query || "*").trim();
    const matches = [];
    const seenIds = new Set();

    const addMatch = (rawNode, kindLabel) => {
      const node = this.resolver.normalizeDeclarationNode(rawNode);
      if (!node || !this.ctx.isInWorkspaceNode(node)) return;
      const symbolId = this.resolver.getSymbolId(node);
      if (!symbolId || seenIds.has(symbolId)) return;

      const name = this.resolver.getDisplayName(node);
      const shortType = this.resolver.getShortContainerName(node);
      const sf = node.getSourceFile();
      const modName = this.ctx.getModuleDisplayName(sf);
      const fullName = shortType ? `${modName}.${shortType}.${name}` : `${modName}.${name}`;

      if (!this.matchesQuery(name, shortType ? `${shortType}.${name}` : name, fullName, q)) {
        return;
      }

      seenIds.add(symbolId);
      const startLine = sf.getLineAndCharacterOfPosition(this.getCleanDeclarationStart(node, sf)).line + 1;
      matches.push({
        symbolId,
        kind: kindLabel,
        name,
        fullName: shortType ? `${shortType}.${name}` : name,
        signature: this.buildSignatureText(node, kindLabel),
        filePath: this.ctx.getRelativePath(sf.fileName),
        line: startLine,
      });
    };

    const includeTypes = kindFilter === "all" || kindFilter === "class" || kindFilter === "type";
    const includeMethods = kindFilter === "all" || kindFilter === "method";

    if (includeTypes) {
      for (const cls of this.ctx.allClasses) addMatch(cls, "Class");
      for (const iface of this.ctx.allInterfaces) addMatch(iface, "Interface");
      for (const ta of this.ctx.allTypeAliases) addMatch(ta, "TypeAlias");
      for (const en of this.ctx.allEnums) addMatch(en, "Enum");
      for (const ns of this.ctx.allNamespaces) addMatch(ns, "Namespace");
      for (const obj of this.ctx.allObjectLiterals) addMatch(obj.node, "Class");
    }

    if (includeMethods) {
      for (const cls of this.ctx.allClasses) {
        for (const m of cls.members) {
          if (ts.isConstructorDeclaration(m) && m.body) {
            addMatch(m, "Constructor");
          } else if (ts.isMethodDeclaration(m) && (m.body || this.resolver.hasModifier(m, ts.SyntaxKind.AbstractKeyword))) {
            addMatch(m, "Method");
          } else if (ts.isPropertyDeclaration(m) && this.ctx.unwrapFunctionInitializer(m.initializer)) {
            addMatch(m, "Method");
          } else if (ts.isGetAccessorDeclaration(m) && m.body) {
            addMatch(m, "PropertyGet");
          } else if (ts.isSetAccessorDeclaration(m) && m.body) {
            addMatch(m, "PropertySet");
          }
        }
      }

      for (const iface of this.ctx.allInterfaces) {
        for (const m of iface.members) {
          if (ts.isMethodSignature(m)) {
            addMatch(m, "Method");
          }
        }
      }

      for (const fnNode of this.ctx.allFunctions) {
        addMatch(fnNode, "Function");
      }

      for (const obj of this.ctx.allObjectLiterals) {
        for (const cp of obj.callableProps) {
          addMatch(cp.node, "Method");
        }
      }
    }

    matches.sort((a, b) => {
      const sa = this.scoreMatch(a, q);
      const sb = this.scoreMatch(b, q);
      if (sa !== sb) return sa - sb;
      if (a.filePath !== b.filePath) return a.filePath.localeCompare(b.filePath);
      return a.line - b.line;
    });

    return {
      projectRoot: this.ctx.rootPath.replace(/\\/g, "/"),
      query,
      matches: matches.slice(0, limit),
    };
  }

  // =========================================================================
  // 2. Flow Graph Extraction (`extract` command)
  // =========================================================================

  extractFlowGraph(entrySpecs, title, userQuery) {
    const rootNodes = [];
    const seenRootIds = new Set();

    for (const spec of entrySpecs) {
      for (const resolved of this.resolveEntrySpec(spec)) {
        const id = this.resolver.getSymbolId(resolved);
        if (id && !seenRootIds.has(id)) {
          seenRootIds.add(id);
          rootNodes.push(resolved);
        }
      }
    }

    if (rootNodes.length === 0) {
      throw new Error(
        `No matching TypeScript entry symbol found for: ${entrySpecs.join(", ")}. Run 'search --lang typescript' first to inspect symbol names.`
      );
    }

    const definitions = {};
    const queue = [];
    const enqueuedIds = new Set();

    const enqueue = (rawNode) => {
      const norm = this.resolver.normalizeDeclarationNode(rawNode);
      if (!norm || !this.ctx.isInWorkspaceNode(norm)) return;
      const id = this.resolver.getSymbolId(norm);
      if (id && !enqueuedIds.has(id)) {
        enqueuedIds.add(id);
        queue.push({ node: norm, symbolId: id });
      }
    };

    for (const rn of rootNodes) {
      enqueue(rn);
    }

    while (queue.length > 0) {
      const { node, symbolId } = queue.shift();
      if (definitions[symbolId]) continue;

      const discovered = [];
      let def = null;
      if (this.resolver.isExecutableDeclaration(node)) {
        def = this.buildExecutableDefinition(node, symbolId, discovered);
      } else if (this.resolver.isTypeContainerDeclaration(node)) {
        def = this.buildContainerDefinition(node, symbolId, discovered);
      }

      if (!def) continue;
      definitions[symbolId] = def;

      for (const nextNode of discovered) {
        enqueue(nextNode);
      }
    }

    // Expand initial call-flow TreeNodes (`linkKind === "call"` expands; `type`/`member` stay on-demand in `definitions`)
    let nextNodeSeq = 1;
    const primaryNodeBySymbol = new Map();
    const nodesList = [];
    const rootNodeIds = [];

    const expandTree = (symbolId, parentNodeId, viaCallSite, implIndex, implCount, depth, ancestorSymbols) => {
      const def = definitions[symbolId];
      if (!def) return;

      const nodeId = `node_${nextNodeSeq++}`;
      const isCycle = ancestorSymbols.has(symbolId);
      const alreadySeen = primaryNodeBySymbol.has(symbolId);
      const firstNodeId = primaryNodeBySymbol.get(symbolId) || null;
      const isDuplicate = alreadySeen || isCycle;

      if (!alreadySeen) {
        primaryNodeBySymbol.set(symbolId, nodeId);
      }

      let hlLine = null;
      if (viaCallSite?.targetMemberLines && viaCallSite.targetMemberLines[symbolId] != null) {
        hlLine = viaCallSite.targetMemberLines[symbolId];
      }

      const treeNode = {
        nodeId,
        symbolId,
        parentNodeId,
        viaCallSiteId: viaCallSite ? viaCallSite.callSiteId : null,
        linkKind: viaCallSite ? viaCallSite.linkKind : "root",
        viaLine: viaCallSite ? viaCallSite.line : null,
        viaCalleeText: viaCallSite ? viaCallSite.calleeText : null,
        highlightLine: hlLine,
        dispatchKind: viaCallSite ? viaCallSite.dispatchKind : "root",
        declaredSymbol: viaCallSite ? viaCallSite.declaredSymbol : null,
        implementationIndex: implIndex,
        implementationCount: implCount,
        depth,
        isDuplicate,
        isCycle,
        primaryNodeId: isDuplicate ? firstNodeId : null,
        initiallyCollapsed: isDuplicate,
        edgeNote: viaCallSite?.edgeNote || "",
        childNodeIds: [],
      };

      nodesList.push(treeNode);

      if (parentNodeId != null) {
        const parentObj = nodesList.find((n) => n.nodeId === parentNodeId);
        if (parentObj) parentObj.childNodeIds.push(nodeId);
      } else {
        rootNodeIds.push(nodeId);
      }

      if (isDuplicate) return;

      const isTypeKind = ["Class", "Struct", "Enum", "Interface", "Record", "TypeAlias", "Namespace"].includes(def.kind);
      if (isTypeKind && depth > 0) return;

      const nextAncestors = new Set(ancestorSymbols);
      nextAncestors.add(symbolId);

      for (const cs of def.callSites) {
        if (cs.linkKind !== "call" && depth > 0) continue;
        if (cs.linkKind !== "call" && !["Class", "Struct", "Namespace"].includes(def.kind)) continue;

        const validTargets = cs.targetSymbolIds.filter((tid) => Boolean(definitions[tid]));
        const totalImpls = validTargets.length;
        for (let i = 0; i < totalImpls; i++) {
          expandTree(validTargets[i], nodeId, cs, i + 1, totalImpls, depth + 1, nextAncestors);
        }
      }
    };

    for (const rn of rootNodes) {
      const rootSymId = this.resolver.getSymbolId(rn);
      expandTree(rootSymId, null, null, 1, 1, 0, new Set());
    }

    const computedTitle =
      title && title.trim()
        ? title.trim()
        : this.buildDefaultTitle(rootNodes, definitions);

    return {
      schemaVersion: "1.0",
      metadata: {
        title: computedTitle,
        query: userQuery || entrySpecs.join(", "),
        language: "typescript",
        projectRoot: this.ctx.rootPath.replace(/\\/g, "/"),
        generatedAt: new Date().toISOString(),
        summary: "",
        rootNodeIds,
        stats: {
          definitionCount: Object.keys(definitions).length,
          nodeCount: nodesList.length,
          analyzedFileCount: this.ctx.workspaceSourceFiles.length,
        },
      },
      definitions,
      nodes: nodesList,
    };
  }

  // =========================================================================
  // 3. Entry Point Resolution (`Class.method`, `file.ts:line`, `func`, etc.)
  // =========================================================================

  resolveEntrySpec(spec) {
    const { ts, checker } = this;
    const trimmed = (spec || "").trim();
    if (!trimmed) return [];

    // Collect all candidate declarations in workspace
    const allExecCandidates = [];
    const allTypeCandidates = [];

    for (const cls of this.ctx.allClasses) {
      allTypeCandidates.push(cls);
      for (const m of cls.members) {
        if (
          (ts.isMethodDeclaration(m) && (m.body || this.resolver.hasModifier(m, ts.SyntaxKind.AbstractKeyword))) ||
          (ts.isConstructorDeclaration(m) && m.body) ||
          (ts.isPropertyDeclaration(m) && this.ctx.unwrapFunctionInitializer(m.initializer)) ||
          (ts.isGetAccessorDeclaration(m) && m.body) ||
          (ts.isSetAccessorDeclaration(m) && m.body)
        ) {
          allExecCandidates.push(m);
        }
      }
    }
    for (const iface of this.ctx.allInterfaces) {
      allTypeCandidates.push(iface);
      for (const m of iface.members) {
        if (ts.isMethodSignature(m)) allExecCandidates.push(m);
      }
    }
    for (const ta of this.ctx.allTypeAliases) allTypeCandidates.push(ta);
    for (const en of this.ctx.allEnums) allTypeCandidates.push(en);
    for (const ns of this.ctx.allNamespaces) allTypeCandidates.push(ns);
    for (const fn of this.ctx.allFunctions) allExecCandidates.push(fn);
    for (const obj of this.ctx.allObjectLiterals) {
      allTypeCandidates.push(this.resolver.normalizeDeclarationNode(obj.node));
      for (const cp of obj.callableProps) allExecCandidates.push(cp.node);
    }

    // 1. Exact symbolId match
    for (const cand of [...allExecCandidates, ...allTypeCandidates]) {
      if (this.resolver.getSymbolId(cand) === trimmed) {
        return [cand];
      }
    }

    // 2. `file.ts:line` syntax (e.g. `src/MainServer.ts:48`)
    const colonIdx = trimmed.lastIndexOf(":");
    if (colonIdx > 0 && /^\d+$/.test(trimmed.slice(colonIdx + 1))) {
      const targetLine = parseInt(trimmed.slice(colonIdx + 1), 10);
      const filePart = trimmed.slice(0, colonIdx).replace(/\\/g, "/").toLowerCase();

      for (const sf of this.ctx.workspaceSourceFiles) {
        const normPath = sf.fileName.replace(/\\/g, "/").toLowerCase();
        if (normPath.endsWith(filePart)) {
          const lineStarts = sf.getLineStarts();
          if (targetLine >= 1 && targetLine <= lineStarts.length) {
            const linePos = lineStarts[targetLine - 1];
            const found = this.findSmallestEnclosingSymbolAtPos(sf, linePos);
            if (found) return [found];
          }
        }
      }
    }

    // 3. Name / QualifiedName matching (exact case preferred, then case-insensitive!)
    let cleanName = trimmed;
    const parenIdx = cleanName.indexOf("(");
    if (parenIdx > 0) cleanName = cleanName.slice(0, parenIdx).trim();
    const cleanLower = cleanName.toLowerCase();

    const exactCaseExec = [];
    const ciExec = [];
    const ciShortExec = [];

    for (const cand of allExecCandidates) {
      const name = this.resolver.getDisplayName(cand).replace(/\(\)$/, "");
      const shortType = this.resolver.getShortContainerName(cand);
      const sf = cand.getSourceFile();
      const modBase = sf.fileName.replace(/\\/g, "/").split("/").pop().replace(/\..+$/, "");

      const shortPair = shortType ? `${shortType}.${name}` : name;
      const modPair = `${modBase}.${name}`;

      if (shortPair === cleanName || modPair === cleanName) {
        exactCaseExec.push(cand);
      } else if (shortPair.toLowerCase() === cleanLower || modPair.toLowerCase() === cleanLower) {
        ciExec.push(cand);
      } else if (name === cleanName) {
        ciShortExec.unshift(cand);
      } else if (name.toLowerCase() === cleanLower) {
        ciShortExec.push(cand);
      }
    }

    const chosenExec =
      exactCaseExec.length > 0 ? exactCaseExec : ciExec.length > 0 ? ciExec : ciShortExec;

    if (chosenExec.length > 0) {
      const expanded = [];
      for (const m of chosenExec) {
        const container = this.resolver.getEnclosingContainerNode(m);
        if (container && ts.isInterfaceDeclaration(container)) {
          const iSym = container.name ? checker.getSymbolAtLocation(container.name) : container.symbol;
          const iType = iSym ? checker.getDeclaredTypeOfSymbol(iSym) : null;
          const impls = this.resolver.findInterfaceMemberImplementations(iType, container, this.resolver.getDisplayName(m));
          if (impls.length > 0) {
            expanded.push(...impls);
            continue;
          }
        }
        if (this.resolver.hasModifier(m, ts.SyntaxKind.AbstractKeyword) && container && ts.isClassDeclaration(container)) {
          const impls = this.resolver.findClassPolymorphicImplementations(container, container, this.resolver.getDisplayName(m), m);
          if (impls.length > 0) {
            expanded.push(...impls);
            continue;
          }
        }
        expanded.push(this.resolver.normalizeDeclarationNode(m));
      }
      return expanded;
    }

    // 4. Type / Class / Interface matching
    const matchedTypes = allTypeCandidates.filter((t) => {
      const tName = this.resolver.getDisplayName(t);
      return tName === cleanName || tName.toLowerCase() === cleanLower;
    });

    if (matchedTypes.length > 0) {
      const expandedTypes = [];
      for (const t of matchedTypes) {
        if (ts.isInterfaceDeclaration(t)) {
          const iSym = t.name ? checker.getSymbolAtLocation(t.name) : t.symbol;
          const iType = iSym ? checker.getDeclaredTypeOfSymbol(iSym) : null;
          const impls = this.resolver.findConcreteTypeImplementationsOfInterface(t, iType);
          if (impls.length > 0) {
            expandedTypes.push(...impls);
            continue;
          }
        }
        expandedTypes.push(t);
      }
      return expandedTypes;
    }

    return [];
  }

  findSmallestEnclosingSymbolAtPos(sf, pos) {
    let bestExec = null;
    let bestType = null;

    const visit = (node) => {
      if (pos < node.getFullStart() || pos > node.getEnd()) return;
      if (this.resolver.isExecutableDeclaration(node)) {
        bestExec = this.resolver.normalizeDeclarationNode(node);
      } else if (this.resolver.isTypeContainerDeclaration(node)) {
        bestType = this.resolver.normalizeDeclarationNode(node);
      }
      this.ts.forEachChild(node, visit);
    };

    visit(sf);
    return bestExec || bestType;
  }

  // =========================================================================
  // 4. SymbolDefinition & CallSite Extraction
  // =========================================================================

  buildExecutableDefinition(node, symbolId, discovered) {
    const { ts, checker } = this;
    const sf = node.getSourceFile();

    // For top-level `export const fn = (...) => { ... }`, capture enclosing VariableStatement so `export const` is shown cleanly!
    const spanNode = this.getSnippetSpanNode(node);
    const cleanStartPos = this.getCleanDeclarationStart(spanNode, sf);
    const startLine = sf.getLineAndCharacterOfPosition(cleanStartPos).line + 1;
    const endLine = sf.getLineAndCharacterOfPosition(spanNode.getEnd()).line + 1;

    const { cleanLines, dedentSpaces } = this.extractDedentedLines(sf, startLine, endLine);

    const containerNode = this.resolver.getEnclosingContainerNode(node);
    let containingTypeSymbolId = null;
    if (containerNode && this.ctx.isInWorkspaceNode(containerNode)) {
      containingTypeSymbolId = this.resolver.getSymbolId(containerNode);
      discovered.push(containerNode);
    }

    const callSites = this.extractLinksInsideSyntax(
      spanNode,
      node,
      sf,
      startLine,
      endLine,
      dedentSpaces,
      null,
      false,
      discovered
    );

    const shortType = this.resolver.getShortContainerName(node);
    const containingType = shortType || this.ctx.getModuleDisplayName(sf);
    const kind = this.mapExecutableKind(node);
    const implInterfaces = this.findImplementedInterfaceLabels(node, containerNode);
    const overridesSymbol = this.findOverriddenBaseSymbolLabel(node, containerNode);

    return {
      symbolId,
      name: this.resolver.getDisplayName(node),
      containingType,
      shortType,
      containingTypeSymbolId,
      signature: this.buildSignatureText(node, kind),
      kind,
      modifiers: this.extractModifiers(node),
      implementedInterfaces: implInterfaces,
      overridesSymbol,
      language: "typescript",
      filePath: this.ctx.getRelativePath(sf.fileName),
      startLine,
      endLine,
      code: cleanLines.join("\n"),
      summary: "",
      category: this.classifyCategory(shortType, this.resolver.getDisplayName(node), sf),
      callSites,
    };
  }

  buildContainerDefinition(node, symbolId, discovered) {
    const { ts } = this;
    const sf = node.getSourceFile();
    const spanNode = this.getSnippetSpanNode(node);
    const cleanStartPos = this.getCleanDeclarationStart(spanNode, sf);
    const startLine = sf.getLineAndCharacterOfPosition(cleanStartPos).line + 1;
    const endLine = sf.getLineAndCharacterOfPosition(spanNode.getEnd()).line + 1;

    const { cleanLines, dedentSpaces } = this.extractDedentedLines(sf, startLine, endLine);

    const callSites = this.extractLinksInsideSyntax(
      spanNode,
      node,
      sf,
      startLine,
      endLine,
      dedentSpaces,
      symbolId,
      true,
      discovered
    );

    let kind = "Class";
    if (ts.isInterfaceDeclaration(node)) kind = "Interface";
    else if (ts.isTypeAliasDeclaration(node)) kind = "TypeAlias";
    else if (ts.isEnumDeclaration(node)) kind = "Enum";
    else if (ts.isModuleDeclaration(node)) kind = "Namespace";

    const name = this.resolver.getDisplayName(node);
    const parentContainer = this.resolver.getEnclosingContainerNode(node);
    const containingTypeSymbolId =
      parentContainer && this.ctx.isInWorkspaceNode(parentContainer)
        ? this.resolver.getSymbolId(parentContainer)
        : null;

    const implInterfaces = [];
    let baseDisplay = null;
    if (ts.isClassDeclaration(node) || ts.isClassExpression(node)) {
      for (const clause of node.heritageClauses || []) {
        if (clause.token === ts.SyntaxKind.ExtendsKeyword && clause.types.length > 0) {
          baseDisplay = clause.types[0].expression.getText(sf).trim();
        } else if (clause.token === ts.SyntaxKind.ImplementsKeyword) {
          for (const t of clause.types) {
            implInterfaces.push(t.expression.getText(sf).trim());
          }
        }
      }
    }

    return {
      symbolId,
      name,
      containingType: this.ctx.getModuleDisplayName(sf),
      shortType: "",
      containingTypeSymbolId,
      signature: this.buildSignatureText(node, kind),
      kind,
      modifiers: this.extractModifiers(node),
      implementedInterfaces: implInterfaces,
      overridesSymbol: baseDisplay,
      language: "typescript",
      filePath: this.ctx.getRelativePath(sf.fileName),
      startLine,
      endLine,
      code: cleanLines.join("\n"),
      summary: "",
      category: this.classifyCategory(name, "", sf),
      callSites,
    };
  }

  extractLinksInsideSyntax(
    rootSpanNode,
    executableRootNode,
    sf,
    startLine,
    endLine,
    dedentSpaces,
    currentEnclosingTypeId,
    allowNestedExecutableDescent,
    discovered
  ) {
    const { ts, checker } = this;
    const candidates = []; // { priority: 1|2|3, start, end, exprText, resolved }

    const pushCandidate = (priority, hlNodeOrRange, exprText, resolved) => {
      if (!resolved || !resolved.targetNodes || resolved.targetNodes.length === 0) return;
      const start = typeof hlNodeOrRange.start === "number" ? hlNodeOrRange.start : hlNodeOrRange.getStart(sf);
      const end = typeof hlNodeOrRange.end === "number" ? hlNodeOrRange.end : hlNodeOrRange.getEnd();
      if (end <= start) return;
      candidates.push({ priority, start, end, exprText: this.compactSingleLine(exprText), resolved });
    };

    const visit = (node) => {
      if (
        !allowNestedExecutableDescent &&
        node !== executableRootNode &&
        node !== rootSpanNode &&
        this.isNestedBoundary(node, executableRootNode)
      ) {
        return;
      }

      // 1. CallExpression (`foo()`, `obj.bar()`, `obj?.bar()`, `super()`)
      if (ts.isCallExpression(node)) {
        const resolved = this.resolver.resolveCallExpression(node);
        if (resolved) {
          const hlNode = this.getCallHighlightNode(node.expression);
          pushCandidate(1, hlNode, node.getText(sf), resolved);
        } else {
          // Check standard higher-order array/promise callbacks like `items.map(this.transform)` where a function reference is passed directly!
          if (ts.isPropertyAccessExpression(node.expression) && ARRAY_OR_PROMISE_HOF.has(node.expression.name.text)) {
            for (const arg of node.arguments) {
              if (!ts.isArrowFunction(arg) && !ts.isFunctionExpression(arg)) {
                const fnTargets = this.resolver.extractDirectCallableTargetsFromExpr(arg);
                if (fnTargets.length > 0) {
                  const hlArg = ts.isPropertyAccessExpression(arg) ? arg.name : arg;
                  pushCandidate(1, hlArg, arg.getText(sf), {
                    linkKind: "call",
                    dispatchKind: "direct",
                    declaredSymbolDisplay: this.resolver.getQualifiedDisplayName(fnTargets[0]),
                    targetNodes: fnTargets,
                  });
                }
              }
            }
          }
        }
      }

      // 2. NewExpression (`new SendRetryPolicy(...)` or `new ServerConfig()`)
      else if (ts.isNewExpression(node)) {
        const resolved = this.resolver.resolveNewExpression(node, currentEnclosingTypeId);
        if (resolved) {
          const priority = resolved.linkKind === "call" ? 1 : 3;
          const hlNode = this.getCallHighlightNode(node.expression);
          pushCandidate(priority, hlNode, node.getText(sf), resolved);
        }
      }

      // 3. TaggedTemplateExpression (e.g., `` sql`SELECT ...` ``)
      else if (ts.isTaggedTemplateExpression(node)) {
        const sig = checker.getResolvedSignature(node);
        const decl = this.resolver.normalizeDeclarationNode(sig?.declaration);
        if (decl && this.resolver.isExecutableDeclaration(decl)) {
          const hlNode = this.getCallHighlightNode(node.tag);
          pushCandidate(1, hlNode, node.getText(sf), {
            linkKind: "call",
            dispatchKind: "direct",
            declaredSymbolDisplay: this.resolver.getQualifiedDisplayName(decl),
            targetNodes: [decl],
          });
        }
      }

      // 4. JSX Component Elements (`<UserProfile />`, `<Layout>...</Layout>`)
      else if (ts.isJsxOpeningElement(node) || ts.isJsxSelfClosingElement(node)) {
        const resolved = this.resolver.resolveJsxElement(node);
        if (resolved) {
          const hlNode = ts.isPropertyAccessExpression(node.tagName) ? node.tagName.name : node.tagName;
          pushCandidate(1, hlNode, node.getText(sf), resolved);
        }
      }

      // 5. Variable declaration keyword (`const` / `let` / `var`) when type is inferred (no explicit `: Type`) and resolves to a workspace type!
      else if (ts.isVariableDeclarationList(node)) {
        const firstDecl = node.declarations[0];
        if (firstDecl && !firstDecl.type && firstDecl.initializer && !this.ctx.unwrapFunctionInitializer(firstDecl.initializer)) {
          const inferredType = checker.getTypeAtLocation(firstDecl.name);
          const typeResolved = this.resolver.resolveTypeReference(inferredType, currentEnclosingTypeId);
          if (typeResolved) {
            const kwStart = node.getStart(sf);
            const kwMatch = /^(const|let|var)\b/.exec(sf.text.slice(kwStart, kwStart + 10));
            if (kwMatch) {
              pushCandidate(
                3,
                { start: kwStart, end: kwStart + kwMatch[1].length },
                `${kwMatch[1]} (${typeResolved.declaredSymbolDisplay})`,
                typeResolved
              );
            }
          }
        }
      }

      // 6. Identifiers (Property getters/setters, Fields, Enum members, Method references, Type annotations!)
      else if (ts.isIdentifier(node) || ts.isPrivateIdentifier(node)) {
        this.inspectIdentifierCandidate(node, executableRootNode, rootSpanNode, sf, currentEnclosingTypeId, pushCandidate);
      }

      ts.forEachChild(node, visit);
    };

    visit(rootSpanNode);

    // Deduplicate overlapping spans (keep highest priority: 1=call > 2=member > 3=type, then earliest start)
    candidates.sort((a, b) => {
      if (a.priority !== b.priority) return a.priority - b.priority;
      if (a.start !== b.start) return a.start - b.start;
      return b.end - a.end;
    });

    const accepted = [];
    for (const cand of candidates) {
      const overlaps = accepted.some((ex) => cand.start < ex.end && ex.start < cand.end);
      if (!overlaps) {
        accepted.push(cand);
      }
    }

    accepted.sort((a, b) => a.start - b.start);

    const callSites = [];
    const discoveredIds = new Set();
    let csSeq = 1;
    const lineStarts = sf.getLineStarts();

    for (const hit of accepted) {
      const startLC = sf.getLineAndCharacterOfPosition(hit.start);
      const endLC = sf.getLineAndCharacterOfPosition(hit.end);
      const absLine = startLC.line + 1;
      if (absLine < startLine || absLine > endLine) continue;

      const lineStartOffset = lineStarts[absLine - 1];
      const lineEndOffset = absLine < lineStarts.length ? lineStarts[absLine] : sf.text.length;
      const rawOrigLine = sf.text.slice(lineStartOffset, lineEndOffset).replace(/\r?\n$/, "");

      const origStartCol0 = startLC.character;
      const origEndCol0 = startLC.line === endLC.line ? endLC.character : rawOrigLine.length;

      const expandedStartCol0 = this.visualColumnAfterTabExpansion(rawOrigLine, origStartCol0);
      const expandedEndCol0 = this.visualColumnAfterTabExpansion(rawOrigLine, origEndCol0);

      const relCol1 = Math.max(1, expandedStartCol0 - dedentSpaces + 1);
      const relEndCol1 = Math.max(relCol1 + 1, expandedEndCol0 - dedentSpaces + 1);

      const calleeText = sf.text.slice(hit.start, hit.end).trim();
      const targetIds = [];

      for (const targetNode of hit.resolved.targetNodes) {
        const tid = this.resolver.getSymbolId(targetNode);
        if (!tid) continue;
        if (!targetIds.includes(tid)) {
          targetIds.push(tid);
        }
        if (!discoveredIds.has(tid)) {
          discoveredIds.add(tid);
          discovered.push(targetNode);
        }
      }

      if (targetIds.length === 0) continue;

      callSites.push({
        callSiteId: `cs_${csSeq++}`,
        linkKind: hit.resolved.linkKind,
        line: absLine,
        relativeLine: absLine - startLine,
        column: relCol1,
        endColumn: relEndCol1,
        calleeText,
        expressionText: hit.exprText,
        declaredSymbol: hit.resolved.declaredSymbolDisplay,
        dispatchKind: hit.resolved.dispatchKind,
        targetSymbolIds: targetIds,
        targetMemberLines: hit.resolved.targetMemberLines || null,
        edgeNote: "",
      });
    }

    return callSites;
  }

  inspectIdentifierCandidate(identNode, executableRootNode, rootSpanNode, sf, currentEnclosingTypeId, pushCandidate) {
    const { ts, checker } = this;
    const parent = identNode.parent;
    if (!parent) return;

    // Skip import/export specifiers and declaration names of the symbol itself
    if (
      ts.isImportSpecifier(parent) ||
      ts.isImportClause(parent) ||
      ts.isNamespaceImport(parent) ||
      ts.isExportSpecifier(parent)
    ) {
      return;
    }

    // Skip own declaration name (e.g. `sendData` in `public sendData(...)` or `class MainServer`)
    if (this.isOwnDeclarationName(identNode, executableRootNode, rootSpanNode)) {
      return;
    }

    // Skip direct callee of CallExpression or NewExpression (already handled at priority 1)
    if (ts.isCallExpression(parent) && parent.expression === identNode) return;
    if (ts.isNewExpression(parent) && parent.expression === identNode) return;
    if (ts.isPropertyAccessExpression(parent) && parent.name === identNode) {
      if (ts.isCallExpression(parent.parent) && parent.parent.expression === parent) return;
      if (ts.isNewExpression(parent.parent) && parent.parent.expression === parent) return;
    }

    // Check if inside a TypeReference / HeritageClause / TypeQuery (`ISessionTransport`, `ClientSession`, `PacketId`)
    if (
      (ts.isTypeReferenceNode(parent) && (parent.typeName === identNode || (ts.isQualifiedName(parent.typeName) && parent.typeName.right === identNode))) ||
      (ts.isQualifiedName(parent) && parent.right === identNode && ts.isTypeReferenceNode(parent.parent)) ||
      ts.isExpressionWithTypeArguments(parent)
    ) {
      const t = checker.getTypeAtLocation(parent);
      const typeResolved = this.resolver.resolveTypeReference(t, currentEnclosingTypeId);
      if (typeResolved) {
        pushCandidate(3, identNode, identNode.getText(sf), typeResolved);
      }
      return;
    }

    const rawSym = checker.getSymbolAtLocation(identNode);
    const sym = this.resolver.unwrapAliasSymbol(rawSym);
    if (!sym) return;

    const exprContext = ts.isPropertyAccessExpression(parent) && parent.name === identNode ? parent : identNode;
    const recvType = ts.isPropertyAccessExpression(exprContext)
      ? checker.getNonNullableType(checker.getTypeAtLocation(exprContext.expression))
      : null;

    const decls = (sym.getDeclarations?.() || []).filter((d) => this.ctx.isInWorkspaceNode(d));
    if (decls.length === 0) return;

    // 1. Custom `get` / `set` accessor access -> `call` (inside method) or `member` (inside class view)!
    const isWrite =
      ts.isBinaryExpression(exprContext.parent) &&
      exprContext.parent.left === exprContext &&
      exprContext.parent.operatorToken.kind === ts.SyntaxKind.EqualsToken;

    const getterDecl = decls.find((d) => ts.isGetAccessorDeclaration(d) && d.body);
    const setterDecl = decls.find((d) => ts.isSetAccessorDeclaration(d) && d.body);
    const activeAccessor = isWrite ? setterDecl : getterDecl || setterDecl;

    if (activeAccessor) {
      const linkKind = currentEnclosingTypeId == null ? "call" : "member";
      const container = this.resolver.getEnclosingContainerNode(activeAccessor);
      let targets = [activeAccessor];
      let dispatchKind = "direct";

      if (container && (ts.isClassDeclaration(container) || ts.isClassExpression(container)) && recvType) {
        const recvCls = this.resolver.getClassDeclarationFromType(recvType) || container;
        const poly = this.resolver.findClassPolymorphicImplementations(
          recvCls,
          container,
          this.ctx.getPropertyOrMethodName(activeAccessor),
          activeAccessor
        );
        if (poly.length > 0) {
          targets = poly;
          if (poly.length > 1 || poly[0] !== activeAccessor) dispatchKind = "override";
        }
      }

      pushCandidate(linkKind === "call" ? 1 : 2, identNode, exprContext.getText(sf), {
        linkKind,
        dispatchKind,
        declaredSymbolDisplay: this.resolver.getQualifiedDisplayName(activeAccessor),
        targetNodes: targets,
      });
      return;
    }

    // 2. Interface readonly/getter property implemented as a getter or property in concrete classes (e.g. `handler.targetPacketId`)
    const sigOrPropDecl = decls[0];
    const declContainer = this.resolver.getEnclosingContainerNode(sigOrPropDecl);
    if (declContainer && ts.isInterfaceDeclaration(declContainer) && ts.isPropertySignature(sigOrPropDecl)) {
      const propName = sym.getName();
      const iSym = declContainer.name ? checker.getSymbolAtLocation(declContainer.name) : declContainer.symbol;
      const iType = iSym ? checker.getDeclaredTypeOfSymbol(iSym) : null;
      // Check if concrete implementations use `get targetPacketId()`!
      const getterImpls = [];
      for (const cls of this.ctx.allClasses) {
        if (this.resolver.isAbstractClass(cls)) continue;
        if (!this.resolver.classImplementsOrMatchesInterface(cls, declContainer, iType, propName)) continue;
        const m = this.resolver.findMostDerivedMemberInClass(cls, propName);
        if (m && ts.isGetAccessorDeclaration(m)) getterImpls.push(m);
      }
      if (getterImpls.length > 0 && currentEnclosingTypeId == null) {
        pushCandidate(1, identNode, exprContext.getText(sf), {
          linkKind: "call",
          dispatchKind: "interface",
          declaredSymbolDisplay: `${declContainer.name.text}.${propName}`,
          targetNodes: this.resolver.sortTargetNodes(getterImpls),
        });
        return;
      }
    }

    // 3. Function / Method group reference passed as value (`Room.netSendFunc = this.sendData`) -> `member` link!
    const execDecl = this.resolver.findExecutableFromSymbol(sym);
    if (execDecl && !ts.isParameter(identNode.parent) && !ts.isVariableDeclaration(identNode.parent)) {
      // Avoid linking variable declaration's own name (`const fn = () => {}`)
      if (!(ts.isVariableDeclaration(execDecl) && execDecl.name === identNode)) {
        pushCandidate(2, identNode, exprContext.getText(sf), {
          linkKind: "member",
          dispatchKind: "member",
          declaredSymbolDisplay: this.resolver.getQualifiedDisplayName(execDecl),
          targetNodes: [execDecl],
        });
        return;
      }
    }

    // 4. Property / Field / Parameter-Property / Enum Member access -> `member` link with line highlight!
    if (
      decls.some(
        (d) =>
          ts.isPropertyDeclaration(d) ||
          ts.isPropertySignature(d) ||
          ts.isPropertyAssignment(d) ||
          ts.isEnumMember(d) ||
          (ts.isParameter(d) && d.modifiers?.length > 0)
      )
    ) {
      // Skip declaration's own name inside its own property declaration unless inside a full class card where type is linked
      if (decls.some((d) => d.name === identNode)) return;

      const memberResolved = this.resolver.resolveDataMemberReference(sym, exprContext, recvType, currentEnclosingTypeId);
      if (memberResolved) {
        pushCandidate(2, identNode, exprContext.getText(sf), memberResolved);
      }
      return;
    }

    // 5. Class / Enum / Namespace value identifier (e.g. `MainServer.mainLogger`, `PacketId.ReqLogin`, `ClientSession.createIndexPool`)
    if (decls.some((d) => this.resolver.isTypeContainerDeclaration(d))) {
      const containerDecl = this.resolver.normalizeDeclarationNode(decls.find((d) => this.resolver.isTypeContainerDeclaration(d)));
      if (containerDecl && this.resolver.getSymbolId(containerDecl) !== currentEnclosingTypeId) {
        const tSym = containerDecl.name ? checker.getSymbolAtLocation(containerDecl.name) : sym;
        const tObj = tSym ? checker.getDeclaredTypeOfSymbol(tSym) : null;
        const resolved = tObj
          ? this.resolver.resolveTypeReference(tObj, currentEnclosingTypeId)
          : {
              linkKind: "type",
              dispatchKind: "type",
              declaredSymbolDisplay: this.resolver.getDisplayName(containerDecl),
              targetNodes: [containerDecl],
            };
        if (resolved) {
          pushCandidate(3, identNode, identNode.getText(sf), resolved);
        }
      }
    }
  }

  // =========================================================================
  // 5. Formatting, Span & Dedent Utilities
  // =========================================================================

  isNestedBoundary(node, rootExecNode) {
    const { ts } = this;
    if (
      ts.isFunctionDeclaration(node) ||
      ts.isMethodDeclaration(node) ||
      ts.isConstructorDeclaration(node) ||
      ts.isGetAccessorDeclaration(node) ||
      ts.isSetAccessorDeclaration(node) ||
      ts.isClassDeclaration(node) ||
      ts.isClassExpression(node)
    ) {
      return true;
    }

    if (ts.isArrowFunction(node) || ts.isFunctionExpression(node)) {
      // If this arrow function IS the body of `rootExecNode` (e.g. `const fn = () => { ... }` or `prop = () => { ... }`), DO NOT block it!
      if (
        (ts.isVariableDeclaration(rootExecNode) || ts.isPropertyDeclaration(rootExecNode) || ts.isPropertyAssignment(rootExecNode)) &&
        this.ctx.unwrapFunctionInitializer(rootExecNode.initializer) === node
      ) {
        return false;
      }
      // Block if assigned to a local variable (`const localHelper = () => ...`) or registered as a deferred callback/delegate!
      if (ts.isVariableDeclaration(node.parent) || ts.isPropertyAssignment(node.parent) || ts.isPropertyDeclaration(node.parent)) {
        return true;
      }
      if (this.resolver.registeredLambdaNodes.has(node)) {
        return true;
      }
      // Inline callbacks inside `.forEach(...)`, `.map(...)`, `Promise.all(...)`, `transaction(async () => ...)` stay transparent!
      return false;
    }

    return false;
  }

  isOwnDeclarationName(identNode, execRoot, spanRoot) {
    if (execRoot?.name === identNode || spanRoot?.name === identNode) {
      return true;
    }
    return false;
  }

  getSnippetSpanNode(node) {
    const { ts } = this;
    if (ts.isVariableDeclaration(node) && node.parent && ts.isVariableDeclarationList(node.parent)) {
      if (node.parent.declarations.length === 1 && node.parent.parent && ts.isVariableStatement(node.parent.parent)) {
        return node.parent.parent;
      }
      return node.parent;
    }
    return node;
  }

  getCleanDeclarationStart(node, sf) {
    const { ts } = this;
    // Skip leading `@Decorator()` lines if present so code snippet starts cleanly at modifiers/keyword, matching C# behavior
    const modifiers = ts.canHaveModifiers?.(node) ? ts.getModifiers(node) : null;
    const decorators = ts.canHaveDecorators?.(node) ? ts.getDecorators(node) : null;
    if (decorators && decorators.length > 0) {
      if (modifiers && modifiers.length > 0) {
        return modifiers[0].getStart(sf);
      }
      const lastDecEnd = decorators[decorators.length - 1].getEnd();
      const rest = sf.text.slice(lastDecEnd);
      const wsMatch = /^\s*/.exec(rest);
      return lastDecEnd + (wsMatch ? wsMatch[0].length : 0);
    }
    return node.getStart(sf);
  }

  getCallHighlightNode(calleeExpr) {
    const { ts } = this;
    const clean = this.resolver.unwrapParensAndAssertions(calleeExpr);
    if (ts.isPropertyAccessExpression(clean)) {
      return clean.name;
    }
    if (ts.isQualifiedName(clean)) {
      return clean.right;
    }
    return clean;
  }

  extractDedentedLines(sf, startLine, endLine) {
    const allLines = sf.text.split(/\r?\n/);
    const rawLines = [];
    for (let i = startLine - 1; i <= Math.min(endLine - 1, allLines.length - 1); i++) {
      rawLines.push(allLines[i]);
    }

    let minIndent = Number.MAX_SAFE_INTEGER;
    for (const line of rawLines) {
      const expanded = line.replace(/\t/g, "    ");
      if (!expanded.trim()) continue;
      let spaces = 0;
      while (spaces < expanded.length && expanded[spaces] === " ") spaces++;
      if (spaces < minIndent) minIndent = spaces;
    }
    const dedentSpaces = minIndent === Number.MAX_SAFE_INTEGER ? 0 : minIndent;

    const cleanLines = rawLines.map((line) => {
      const expanded = line.replace(/\t/g, "    ");
      if (!expanded.trim()) return "";
      return expanded.length >= dedentSpaces ? expanded.slice(dedentSpaces) : expanded.trimStart();
    });

    return { cleanLines, dedentSpaces };
  }

  visualColumnAfterTabExpansion(rawLine, charIndex) {
    let col = 0;
    const bound = Math.min(charIndex, rawLine.length);
    for (let i = 0; i < bound; i++) {
      col += rawLine[i] === "\t" ? 4 : 1;
    }
    return col;
  }

  compactSingleLine(text) {
    const collapsed = String(text || "")
      .split(/\r?\n/)
      .map((s) => s.trim())
      .filter(Boolean)
      .join(" ");
    return collapsed.length > 120 ? collapsed.slice(0, 117) + "..." : collapsed;
  }

  mapExecutableKind(node) {
    const { ts } = this;
    if (ts.isConstructorDeclaration(node)) return "Constructor";
    if (ts.isGetAccessorDeclaration(node)) return "PropertyGet";
    if (ts.isSetAccessorDeclaration(node)) return "PropertySet";
    if (ts.isMethodDeclaration(node) || ts.isPropertyDeclaration(node) || ts.isPropertyAssignment(node)) return "Method";
    if (ts.isArrowFunction(node) || ts.isFunctionExpression(node)) return "Lambda";
    if (ts.isFunctionDeclaration(node) || ts.isVariableDeclaration(node)) {
      // Check if nested inside another function
      let p = node.parent;
      while (p) {
        if (ts.isFunctionLike(p)) return "LocalFunction";
        p = p.parent;
      }
      return "Function";
    }
    return "Method";
  }

  extractModifiers(node) {
    const { ts } = this;
    const mods = [];
    const rawMods = node.modifiers || [];
    for (const m of rawMods) {
      switch (m.kind) {
        case ts.SyntaxKind.PublicKeyword:
          mods.push("public");
          break;
        case ts.SyntaxKind.ProtectedKeyword:
          mods.push("protected");
          break;
        case ts.SyntaxKind.PrivateKeyword:
          mods.push("private");
          break;
        case ts.SyntaxKind.StaticKeyword:
          mods.push("static");
          break;
        case ts.SyntaxKind.AbstractKeyword:
          mods.push("abstract");
          break;
        case ts.SyntaxKind.OverrideKeyword:
          mods.push("override");
          break;
        case ts.SyntaxKind.AsyncKeyword:
          mods.push("async");
          break;
        case ts.SyntaxKind.ExportKeyword:
          mods.push("export");
          break;
      }
    }
    const fnInit = (ts.isVariableDeclaration(node) || ts.isPropertyDeclaration(node) || ts.isPropertyAssignment(node))
      ? this.ctx.unwrapFunctionInitializer(node.initializer)
      : null;
    if (fnInit && this.resolver.hasModifier(fnInit, ts.SyntaxKind.AsyncKeyword) && !mods.includes("async")) {
      mods.push("async");
    }
    return mods;
  }

  findImplementedInterfaceLabels(memberNode, containerNode) {
    const { ts, checker } = this;
    if (!containerNode || !(ts.isClassDeclaration(containerNode) || ts.isClassExpression(containerNode))) {
      return [];
    }
    const memberName = this.resolver.getDisplayName(memberNode).replace(/\.(get|set)$/, "");
    const labels = [];

    for (const clause of containerNode.heritageClauses || []) {
      if (clause.token !== ts.SyntaxKind.ImplementsKeyword) continue;
      for (const exprType of clause.types) {
        const sym = this.resolver.unwrapAliasSymbol(checker.getSymbolAtLocation(exprType.expression));
        for (const d of sym?.getDeclarations?.() || []) {
          if (ts.isInterfaceDeclaration(d)) {
            const hasMember = d.members.some((im) => this.ctx.getPropertyOrMethodName(im) === memberName);
            if (hasMember) {
              const label = `${d.name.text}.${memberName}`;
              if (!labels.includes(label)) labels.push(label);
            }
          }
        }
      }
    }
    return labels;
  }

  findOverriddenBaseSymbolLabel(memberNode, containerNode) {
    const { ts } = this;
    if (!containerNode || !(ts.isClassDeclaration(containerNode) || ts.isClassExpression(containerNode))) {
      return null;
    }
    if (ts.isConstructorDeclaration(memberNode)) return null;
    const memberName = this.resolver.getDisplayName(memberNode).replace(/\.(get|set)$/, "");

    let baseCls = this.resolver.getBaseClassDeclaration(containerNode);
    const visited = new Set([containerNode]);
    while (baseCls && !visited.has(baseCls)) {
      visited.add(baseCls);
      const found = baseCls.members.find((m) => this.ctx.getPropertyOrMethodName(m) === memberName);
      if (found) {
        return `${baseCls.name?.text || "Base"}.${memberName}`;
      }
      baseCls = this.resolver.getBaseClassDeclaration(baseCls);
    }
    return null;
  }

  buildSignatureText(node, kindLabel) {
    const { ts } = this;
    const sf = node.getSourceFile();
    const spanNode = this.getSnippetSpanNode(node);
    const start = this.getCleanDeclarationStart(spanNode, sf);
    const firstLine = sf.text
      .slice(start, Math.min(sf.text.length, start + 220))
      .split(/\r?\n/)[0]
      .replace(/\s*\{\s*$/, "")
      .replace(/\s*=>\s*\{?\s*$/, "")
      .trim();
    return firstLine || `${kindLabel.toLowerCase()} ${this.resolver.getQualifiedDisplayName(node)}`;
  }

  classifyCategory(typeName, memberName, sf) {
    const combined = `${typeName}.${memberName}.${sf?.fileName || ""}`.toLowerCase();
    if (combined.includes("log")) return "logger";
    if (typeName.toLowerCase().endsWith("handler") || memberName.toLowerCase().endsWith("handler")) return "handler";
    if (
      typeName.toLowerCase().endsWith("helper") ||
      typeName.toLowerCase().endsWith("util") ||
      typeName.toLowerCase().endsWith("utils")
    ) {
      return "utility";
    }
    return "core";
  }

  matchesQuery(shortName, qualifiedShort, fullName, query) {
    if (!query || query === "*") return true;
    const tokens = query
      .split(/[\s.]+/)
      .map((t) => t.trim().toLowerCase())
      .filter(Boolean);
    if (tokens.length === 0) return true;

    const sLower = shortName.toLowerCase();
    const qLower = qualifiedShort.toLowerCase();
    const fLower = fullName.toLowerCase();

    return tokens.every((tok) => sLower.includes(tok) || qLower.includes(tok) || fLower.includes(tok));
  }

  scoreMatch(item, query) {
    const q = (query || "").toLowerCase();
    const nameLower = item.name.toLowerCase();
    const fullLower = item.fullName.toLowerCase();
    if (nameLower === q || fullLower === q) return 0;
    if (fullLower.endsWith("." + q)) return 1;
    if (nameLower.startsWith(q)) return 2;
    return 3;
  }

  buildDefaultTitle(rootNodes, definitions) {
    const names = rootNodes.map((r) => {
      const id = this.resolver.getSymbolId(r);
      const d = definitions[id];
      if (d) return d.shortType ? `${d.shortType}.${d.name}` : d.name;
      return this.resolver.getQualifiedDisplayName(r);
    });
    return `${names.join(", ")} 호출 흐름`;
  }
}
