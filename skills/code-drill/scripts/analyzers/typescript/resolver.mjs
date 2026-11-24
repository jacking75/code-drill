export class SymbolResolver {
  constructor(ctx) {
    this.ctx = ctx;
    this.ts = ctx.ts;
    this.checker = ctx.checker;

    // carrierKey -> Set<ts.Node> (normalized callable declaration nodes)
    this.delegateDirectTargets = new Map();
    // carrierKey -> Set<carrierKey>
    this.delegateFlowLinks = new Map();
    // eventKey -> Set<ts.Node> (EventEmitter .on/.once -> .emit matching)
    this.eventListenersByKey = new Map();
    // Set of ArrowFunction / FunctionExpression nodes registered as deferred callbacks
    this.registeredLambdaNodes = new Set();

    this.symbolIdCache = new WeakMap();
    this.buildDelegateFlowIndex();
  }

  unwrapAliasSymbol(sym) {
    if (!sym) return null;
    const { ts, checker } = this;
    if ((sym.flags & ts.SymbolFlags.Alias) !== 0) {
      try {
        return checker.getAliasedSymbol(sym);
      } catch {
        return sym;
      }
    }
    return sym;
  }

  /**
   * Normalizes an AST declaration node to its canonical definition unit:
   * - ArrowFunction/FunctionExpression inside PropertyDeclaration/PropertyAssignment/VariableDeclaration -> outer declaration
   * - Function/Method/Constructor overload signature without body -> concrete implementation declaration with body
   * - ObjectLiteralExpression assigned to a const/variable -> outer VariableDeclaration when representing the object container
   */
  normalizeDeclarationNode(node) {
    if (!node) return null;
    const { ts, checker } = this;

    if (ts.isArrowFunction(node) || ts.isFunctionExpression(node)) {
      let p = node.parent;
      while (p && (ts.isParenthesizedExpression(p) || ts.isAsExpression(p) || ts.isSatisfiesExpression?.(p) || ts.isNonNullExpression(p))) {
        p = p.parent;
      }
      if (p && (ts.isPropertyDeclaration(p) || ts.isPropertyAssignment(p))) {
        return p;
      }
      if (p && ts.isVariableDeclaration(p) && ts.isIdentifier(p.name)) {
        return p;
      }
      if (p && ts.isCallExpression(p) && p.parent && ts.isVariableDeclaration(p.parent) && ts.isIdentifier(p.parent.name)) {
        if (this.ctx.unwrapFunctionInitializer(p.parent.initializer) === node) {
          return p.parent;
        }
      }
      return node;
    }

    if ((ts.isFunctionDeclaration(node) || ts.isMethodDeclaration(node) || ts.isConstructorDeclaration(node)) && !node.body) {
      const sym = (node.name ? checker.getSymbolAtLocation(node.name) : null) || node.symbol;
      const unwrapped = this.unwrapAliasSymbol(sym);
      const decls = unwrapped?.getDeclarations?.() || [];
      const withBody = decls.find(
        (d) =>
          (ts.isFunctionDeclaration(d) || ts.isMethodDeclaration(d) || ts.isConstructorDeclaration(d)) &&
          Boolean(d.body) &&
          this.ctx.isInWorkspaceNode(d)
      );
      if (withBody) return withBody;
    }

    if (ts.isObjectLiteralExpression(node)) {
      let p = node.parent;
      while (p && (ts.isParenthesizedExpression(p) || ts.isAsExpression(p) || ts.isSatisfiesExpression?.(p))) {
        p = p.parent;
      }
      if (p && ts.isVariableDeclaration(p) && ts.isIdentifier(p.name)) {
        return p;
      }
    }

    return node;
  }

  isExecutableDeclaration(node) {
    if (!node) return false;
    const { ts } = this;
    const norm = this.normalizeDeclarationNode(node);
    if (!norm || !this.ctx.isInWorkspaceNode(norm)) return false;

    if (ts.isMethodDeclaration(norm) || ts.isConstructorDeclaration(norm) || ts.isFunctionDeclaration(norm)) {
      return Boolean(norm.body);
    }
    if (ts.isGetAccessorDeclaration(norm) || ts.isSetAccessorDeclaration(norm)) {
      return Boolean(norm.body);
    }
    if (ts.isPropertyDeclaration(norm) || ts.isPropertyAssignment(norm)) {
      return Boolean(this.ctx.unwrapFunctionInitializer(norm.initializer));
    }
    if (ts.isVariableDeclaration(norm)) {
      return Boolean(this.ctx.unwrapFunctionInitializer(norm.initializer));
    }
    if (ts.isArrowFunction(norm) || ts.isFunctionExpression(norm)) {
      return Boolean(norm.body);
    }
    return false;
  }

  isTypeContainerDeclaration(node) {
    if (!node) return false;
    const { ts } = this;
    const norm = this.normalizeDeclarationNode(node);
    if (!norm || !this.ctx.isInWorkspaceNode(norm)) return false;

    if (
      ts.isClassDeclaration(norm) ||
      ts.isClassExpression(norm) ||
      ts.isInterfaceDeclaration(norm) ||
      ts.isTypeAliasDeclaration(norm) ||
      ts.isEnumDeclaration(norm) ||
      ts.isModuleDeclaration(norm) ||
      ts.isObjectLiteralExpression(norm)
    ) {
      return true;
    }
    // VariableDeclaration holding an ObjectLiteralExpression (e.g. `const fileLogger: IServerLogger = { ... }`)
    if (ts.isVariableDeclaration(norm) && norm.initializer && !this.ctx.unwrapFunctionInitializer(norm.initializer)) {
      const rawInit = this.unwrapParensAndAssertions(norm.initializer);
      if (rawInit && ts.isObjectLiteralExpression(rawInit)) {
        return true;
      }
    }
    return false;
  }

  getSymbolId(rawNode) {
    const node = this.normalizeDeclarationNode(rawNode);
    if (!node) return "";
    if (this.symbolIdCache.has(node)) {
      return this.symbolIdCache.get(node);
    }

    const sf = node.getSourceFile();
    const relPath = this.ctx.getRelativePath(sf.fileName);
    const startLine = sf.getLineAndCharacterOfPosition(node.getStart(sf)).line + 1;
    const qual = this.getQualifiedDisplayName(node);
    const id = `ts:${relPath}#${qual}@L${startLine}`;
    this.symbolIdCache.set(node, id);
    return id;
  }

  getEnclosingContainerNode(node) {
    const { ts } = this;
    let cur = node?.parent;
    while (cur) {
      if (ts.isClassDeclaration(cur) || ts.isClassExpression(cur) || ts.isInterfaceDeclaration(cur) || ts.isEnumDeclaration(cur)) {
        return cur;
      }
      if (ts.isObjectLiteralExpression(cur)) {
        return this.normalizeDeclarationNode(cur);
      }
      if (ts.isModuleDeclaration(cur) && ts.isIdentifier(cur.name)) {
        return cur;
      }
      cur = cur.parent;
    }
    return null;
  }

  getShortContainerName(node) {
    const { ts } = this;
    const container = this.getEnclosingContainerNode(node);
    if (!container) return "";
    if ((ts.isClassDeclaration(container) || ts.isClassExpression(container) || ts.isInterfaceDeclaration(container) || ts.isEnumDeclaration(container) || ts.isModuleDeclaration(container)) && container.name) {
      return container.name.text;
    }
    if (ts.isVariableDeclaration(container) && ts.isIdentifier(container.name)) {
      return container.name.text;
    }
    if (ts.isObjectLiteralExpression(container)) {
      return this.ctx.inferObjectLiteralName(container);
    }
    return "";
  }

  getDisplayName(rawNode) {
    const { ts } = this;
    const node = this.normalizeDeclarationNode(rawNode);
    if (!node) return "anonymous";

    if (ts.isConstructorDeclaration(node)) {
      const clsName = this.getShortContainerName(node) || "Constructor";
      return `${clsName}()`;
    }
    if (ts.isGetAccessorDeclaration(node)) {
      return `${this.ctx.getPropertyOrMethodName(node) || "prop"}.get`;
    }
    if (ts.isSetAccessorDeclaration(node)) {
      return `${this.ctx.getPropertyOrMethodName(node) || "prop"}.set`;
    }
    if (
      ts.isMethodDeclaration(node) ||
      ts.isPropertyDeclaration(node) ||
      ts.isPropertyAssignment(node) ||
      ts.isMethodSignature(node) ||
      ts.isPropertySignature(node)
    ) {
      return this.ctx.getPropertyOrMethodName(node) || "member";
    }
    if (
      (ts.isFunctionDeclaration(node) ||
        ts.isClassDeclaration(node) ||
        ts.isClassExpression(node) ||
        ts.isInterfaceDeclaration(node) ||
        ts.isTypeAliasDeclaration(node) ||
        ts.isEnumDeclaration(node) ||
        ts.isModuleDeclaration(node)) &&
      node.name
    ) {
      return node.name.text;
    }
    if (ts.isVariableDeclaration(node) && ts.isIdentifier(node.name)) {
      return node.name.text;
    }
    if (ts.isObjectLiteralExpression(node)) {
      return this.ctx.inferObjectLiteralName(node);
    }
    if (ts.isArrowFunction(node) || ts.isFunctionExpression(node)) {
      const sf = node.getSourceFile();
      const line = sf.getLineAndCharacterOfPosition(node.getStart(sf)).line + 1;
      return node.name ? node.name.text : `lambda@${line}`;
    }
    return "symbol";
  }

  getQualifiedDisplayName(rawNode) {
    const node = this.normalizeDeclarationNode(rawNode);
    if (!node) return "";
    const isContainer = this.isTypeContainerDeclaration(node) && !this.isExecutableDeclaration(node);
    if (isContainer) {
      return this.getDisplayName(node);
    }
    const shortType = this.getShortContainerName(node);
    const name = this.getDisplayName(node);
    return shortType ? `${shortType}.${name}` : name;
  }

  unwrapParensAndAssertions(expr) {
    const { ts } = this;
    let cur = expr;
    while (
      cur &&
      (ts.isParenthesizedExpression(cur) ||
        ts.isAsExpression(cur) ||
        ts.isTypeAssertionExpression?.(cur) ||
        ts.isSatisfiesExpression?.(cur) ||
        ts.isNonNullExpression(cur))
    ) {
      cur = cur.expression;
    }
    return cur;
  }

  // =========================================================================
  // 1. First-Class Function / Callback / Map / EventEmitter Flow Indexing
  // =========================================================================

  getCarrierKeyFromSymbol(rawSym) {
    const sym = this.unwrapAliasSymbol(rawSym);
    if (!sym) return null;
    const decl = sym.valueDeclaration || sym.declarations?.[0];
    if (!decl || !this.ctx.isInWorkspaceNode(decl)) return null;
    const sf = decl.getSourceFile();
    return `${ this.ctx.getRelativePath(sf.fileName) }:${decl.getStart(sf)}|${sym.getName()}`;
  }

  extractCarrierKeyFromExpr(rawExpr) {
    const { ts, checker } = this;
    const expr = this.unwrapParensAndAssertions(rawExpr);
    if (!expr) return null;

    if (ts.isElementAccessExpression(expr)) {
      return this.extractCarrierKeyFromExpr(expr.expression);
    }

    const sym = checker.getSymbolAtLocation(ts.isPropertyAccessExpression(expr) ? expr.name : expr);
    return this.getCarrierKeyFromSymbol(sym);
  }

  buildDelegateFlowIndex() {
    const { ts, checker } = this;

    const visit = (node) => {
      // 1. Assignments: `a = b`, `this.fn = fn`, `Room.netSendFunc = this.sendData`, `handlers[id] = fn`
      if (ts.isBinaryExpression(node) && node.operatorToken.kind === ts.SyntaxKind.EqualsToken) {
        const lhsKey = this.extractCarrierKeyFromExpr(node.left);
        if (lhsKey) {
          this.registerRhsBinding(lhsKey, node.right);
        }
      }

      // 2. Variable / Property / Parameter initializers
      if (
        (ts.isVariableDeclaration(node) || ts.isPropertyDeclaration(node) || ts.isPropertyAssignment(node) || ts.isParameter(node)) &&
        node.initializer
      ) {
        // Skip standard named function declarations `const foo = () => {}` unless reassigned/propagated,
        // except PropertyDeclaration/PropertyAssignment or Parameter default values
        const sym = node.name ? checker.getSymbolAtLocation(node.name) : null;
        const lhsKey = this.getCarrierKeyFromSymbol(sym);
        if (lhsKey) {
          this.registerRhsBinding(lhsKey, node.initializer);
        }
      }

      // 3. Call & New arguments -> parameter carriers, Map.set, Array.push, EventEmitter.on
      if (ts.isCallExpression(node) || ts.isNewExpression(node)) {
        const args = node.arguments || [];
        if (args.length > 0) {
          const sig = checker.getResolvedSignature(node);
          const decl = sig?.declaration;

          // Bind arguments into workspace target's parameters
          if (decl && this.ctx.isInWorkspaceNode(decl) && Array.isArray(decl.parameters)) {
            for (let i = 0; i < Math.min(args.length, decl.parameters.length); i++) {
              const paramNode = decl.parameters[i];
              const paramSym = paramNode.name ? checker.getSymbolAtLocation(paramNode.name) : null;
              const paramKey = this.getCarrierKeyFromSymbol(paramSym);
              if (paramKey) {
                this.registerRhsBinding(paramKey, args[i]);
              }
            }
          }

          // Collection & EventEmitter patterns on PropertyAccess calls
          if (ts.isCallExpression(node) && ts.isPropertyAccessExpression(node.expression)) {
            const methodName = node.expression.name.text;
            const recvExpr = node.expression.expression;

            if ((methodName === "set" || methodName === "add" || methodName === "push") && args.length >= 1) {
              const recvKey = this.extractCarrierKeyFromExpr(recvExpr);
              if (recvKey) {
                const valArg = methodName === "set" && args.length >= 2 ? args[1] : args[0];
                this.registerRhsBinding(recvKey, valArg);
              }
            } else if ((methodName === "on" || methodName === "once" || methodName === "addListener") && args.length >= 2) {
              const evName = this.extractStringOrEnumKey(args[0]);
              if (evName) {
                const emitterTag = this.getEmitterDomainKey(recvExpr, evName);
                this.registerEventListenerBinding(emitterTag, args[1]);
              }
            } else if (methodName === "get" && args.length >= 1) {
              // `const handler = this.handlerMap.get(id)` -> link collection carrier to LHS variable!
              const recvKey = this.extractCarrierKeyFromExpr(recvExpr);
              if (recvKey && node.parent && ts.isVariableDeclaration(node.parent) && node.parent.name) {
                const varSym = checker.getSymbolAtLocation(node.parent.name);
                const varKey = this.getCarrierKeyFromSymbol(varSym);
                if (varKey) {
                  this.addCarrierLink(recvKey, varKey);
                }
              }
            }
          }
        }
      }

      ts.forEachChild(node, visit);
    };

    for (const sf of this.ctx.workspaceSourceFiles) {
      visit(sf);
    }

    // Fixed-point propagation across up to 6 hops (constructor arg -> param -> property -> local -> call)
    for (let hop = 0; hop < 6; hop++) {
      let changed = false;
      for (const [srcKey, dstKeys] of this.delegateFlowLinks.entries()) {
        const srcTargets = this.delegateDirectTargets.get(srcKey);
        if (!srcTargets || srcTargets.size === 0) continue;

        for (const dstKey of dstKeys) {
          let dstSet = this.delegateDirectTargets.get(dstKey);
          if (!dstSet) {
            dstSet = new Set();
            this.delegateDirectTargets.set(dstKey, dstSet);
          }
          for (const t of srcTargets) {
            if (!dstSet.has(t)) {
              dstSet.add(t);
              changed = true;
            }
          }
        }
      }
      if (!changed) break;
    }
  }

  extractStringOrEnumKey(expr) {
    const { ts, checker } = this;
    const clean = this.unwrapParensAndAssertions(expr);
    if (!clean) return null;
    if (ts.isStringLiteral(clean) || ts.isNoSubstitutionTemplateLiteral(clean) || ts.isNumericLiteral(clean)) {
      return clean.text;
    }
    const t = checker.getTypeAtLocation(clean);
    if (t.isStringLiteral?.() || t.isNumberLiteral?.()) {
      return String(t.value);
    }
    return clean.getText(clean.getSourceFile()).trim();
  }

  getEmitterDomainKey(recvExpr, eventName) {
    const { ts, checker } = this;
    const carrierKey = this.extractCarrierKeyFromExpr(recvExpr);
    if (carrierKey) {
      return `carrier:${carrierKey}#${eventName}`;
    }
    const recvType = checker.getNonNullableType(checker.getTypeAtLocation(recvExpr));
    const sym = recvType.getSymbol?.() || recvType.aliasSymbol;
    const typeName = sym ? sym.getName() : "global";
    return `type:${typeName}#${eventName}`;
  }

  registerEventListenerBinding(emitterTag, handlerExpr) {
    const targets = this.extractDirectCallableTargetsFromExpr(handlerExpr);
    if (targets.length === 0) return;
    let set = this.eventListenersByKey.get(emitterTag);
    if (!set) {
      set = new Set();
      this.eventListenersByKey.set(emitterTag, set);
    }
    for (const t of targets) set.add(t);
  }

  extractDirectCallableTargetsFromExpr(rawExpr) {
    const { ts, checker } = this;
    let expr = this.unwrapParensAndAssertions(rawExpr);
    if (!expr) return [];

    // Unwrap `.bind(this, ...)` -> underlying function expression!
    if (
      ts.isCallExpression(expr) &&
      ts.isPropertyAccessExpression(expr.expression) &&
      expr.expression.name.text === "bind"
    ) {
      expr = this.unwrapParensAndAssertions(expr.expression.expression);
    }

    if (ts.isArrowFunction(expr) || ts.isFunctionExpression(expr)) {
      // Check if it is a trivial single-call forwarding wrapper like `(id, data) => server.sendData(id, data)`
      const forwarded = this.tryUnwrapTrivialForwardingLambda(expr);
      if (forwarded.length > 0) {
        return forwarded;
      }
      if (this.ctx.isInWorkspaceNode(expr)) {
        const norm = this.normalizeDeclarationNode(expr);
        if (norm === expr) {
          this.registeredLambdaNodes.add(expr);
        }
        return [norm];
      }
      return [];
    }

    const sym = this.unwrapAliasSymbol(
      checker.getSymbolAtLocation(ts.isPropertyAccessExpression(expr) ? expr.name : expr)
    );
    if (!sym) return [];

    const results = [];
    for (const decl of sym.getDeclarations?.() || []) {
      const norm = this.normalizeDeclarationNode(decl);
      if (norm && this.isExecutableDeclaration(norm)) {
        results.push(norm);
      }
    }
    return results;
  }

  tryUnwrapTrivialForwardingLambda(fnExpr) {
    const { ts } = this;
    let body = fnExpr.body;
    if (ts.isBlock(body)) {
      if (body.statements.length !== 1) return [];
      const stmt = body.statements[0];
      if (ts.isReturnStatement(stmt) && stmt.expression) {
        body = stmt.expression;
      } else if (ts.isExpressionStatement(stmt)) {
        body = stmt.expression;
      } else {
        return [];
      }
    }

    let inner = this.unwrapParensAndAssertions(body);
    if (inner && ts.isAwaitExpression(inner)) {
      inner = this.unwrapParensAndAssertions(inner.expression);
    }
    if (inner && ts.isCallExpression(inner)) {
      // Only unwrap if no additional statements exist; resolve target method directly!
      const resolved = this.resolveCallTargetNodesSimple(inner);
      if (resolved.length > 0) {
        return resolved;
      }
    }
    return [];
  }

  resolveCallTargetNodesSimple(callExpr) {
    const { ts, checker } = this;
    const sig = checker.getResolvedSignature(callExpr);
    if (sig?.declaration) {
      const norm = this.normalizeDeclarationNode(sig.declaration);
      if (norm && this.isExecutableDeclaration(norm)) {
        return [norm];
      }
    }
    const callee = callExpr.expression;
    const sym = this.unwrapAliasSymbol(
      checker.getSymbolAtLocation(ts.isPropertyAccessExpression(callee) ? callee.name : callee)
    );
    if (!sym) return [];
    const out = [];
    for (const d of sym.getDeclarations?.() || []) {
      const norm = this.normalizeDeclarationNode(d);
      if (norm && this.isExecutableDeclaration(norm)) out.push(norm);
    }
    return out;
  }

  registerRhsBinding(lhsCarrierKey, rawRhsExpr) {
    const rhs = this.unwrapParensAndAssertions(rawRhsExpr);
    if (!rhs) return;

    const directTargets = this.extractDirectCallableTargetsFromExpr(rhs);
    if (directTargets.length > 0) {
      let set = this.delegateDirectTargets.get(lhsCarrierKey);
      if (!set) {
        set = new Set();
        this.delegateDirectTargets.set(lhsCarrierKey, set);
      }
      for (const t of directTargets) {
        set.add(t);
      }
      return;
    }

    const rhsCarrierKey = this.extractCarrierKeyFromExpr(rhs);
    if (rhsCarrierKey && rhsCarrierKey !== lhsCarrierKey) {
      this.addCarrierLink(rhsCarrierKey, lhsCarrierKey);
    }
  }

  addCarrierLink(fromKey, toKey) {
    if (!fromKey || !toKey || fromKey === toKey) return;
    let set = this.delegateFlowLinks.get(fromKey);
    if (!set) {
      set = new Set();
      this.delegateFlowLinks.set(fromKey, set);
    }
    set.add(toKey);
  }

  // =========================================================================
  // 2. Polymorphic Call, Interface, Structural Typing & Union Resolution
  // =========================================================================

  resolveCallExpression(callExpr) {
    const { ts, checker } = this;
    let callee = this.unwrapParensAndAssertions(callExpr.expression);
    if (!callee) return null;

    // 1. `super(...)` constructor call
    if (callee.kind === ts.SyntaxKind.SuperKeyword) {
      const sig = checker.getResolvedSignature(callExpr);
      const decl = this.normalizeDeclarationNode(sig?.declaration);
      if (decl && this.isExecutableDeclaration(decl)) {
        return {
          linkKind: "call",
          dispatchKind: "direct",
          declaredSymbolDisplay: this.getQualifiedDisplayName(decl),
          targetNodes: [decl],
        };
      }
      return null;
    }

    // 2. Handle `fn.call(thisArg, ...)` / `fn.apply(thisArg, ...)`
    if (ts.isPropertyAccessExpression(callee) && (callee.name.text === "call" || callee.name.text === "apply")) {
      callee = this.unwrapParensAndAssertions(callee.expression);
    }

    // 3. EventEmitter `.emit('eventName', ...)` indirect listener resolution
    if (ts.isPropertyAccessExpression(callee) && callee.name.text === "emit" && callExpr.arguments.length >= 1) {
      const evName = this.extractStringOrEnumKey(callExpr.arguments[0]);
      if (evName) {
        const key = this.getEmitterDomainKey(callee.expression, evName);
        const listeners = this.eventListenersByKey.get(key);
        if (listeners && listeners.size > 0) {
          const ordered = this.sortTargetNodes(Array.from(listeners));
          return {
            linkKind: "call",
            dispatchKind: "indirect",
            declaredSymbolDisplay: `emit('${evName}')`,
            targetNodes: ordered,
          };
        }
      }
    }

    // 4. `super.method(...)` direct base call
    if (ts.isPropertyAccessExpression(callee) && callee.expression.kind === ts.SyntaxKind.SuperKeyword) {
      const sym = this.unwrapAliasSymbol(checker.getSymbolAtLocation(callee.name));
      const decl = this.findExecutableFromSymbol(sym);
      if (decl) {
        return {
          linkKind: "call",
          dispatchKind: "direct",
          declaredSymbolDisplay: this.getQualifiedDisplayName(decl),
          targetNodes: [decl],
        };
      }
      return null;
    }

    // 5. Property access call `receiver.method(...)` or `receiver?.method(...)`
    if (ts.isPropertyAccessExpression(callee)) {
      const memberName = callee.name.text;
      const recvExpr = callee.expression;
      const rawRecvType = checker.getTypeAtLocation(recvExpr);
      const recvType = checker.getNonNullableType(rawRecvType);

      // 5a. First check if `callee` itself is a delegate carrier property (e.g. `this.sendFunc(...)`, `Room.netSendFunc(...)`)
      const carrierTargets = this.lookupDelegateTargets(callee);
      if (carrierTargets.length > 0) {
        return {
          linkKind: "call",
          dispatchKind: "delegate",
          declaredSymbolDisplay: this.formatCarrierLabel(callee),
          targetNodes: carrierTargets,
        };
      }

      // 5b. Resolve across Union receiver types (e.g. `type Transport = TcpTransport | WsTransport`)
      if (recvType.isUnion()) {
        const nonNullParts = recvType.types.filter(
          (t) => (t.flags & (ts.TypeFlags.Undefined | ts.TypeFlags.Null | ts.TypeFlags.Never | ts.TypeFlags.Void)) === 0
        );
        if (nonNullParts.length > 1) {
          const mergedNodes = [];
          const seenIds = new Set();
          let anyPoly = false;
          let firstLabel = "";

          for (const partType of nonNullParts) {
            const sub = this.resolveMemberCallOnSingleType(partType, memberName, callExpr);
            if (sub && sub.targetNodes.length > 0) {
              if (!firstLabel) firstLabel = sub.declaredSymbolDisplay;
              if (sub.dispatchKind !== "direct") anyPoly = true;
              for (const tn of sub.targetNodes) {
                const id = this.getSymbolId(tn);
                if (!seenIds.has(id)) {
                  seenIds.add(id);
                  mergedNodes.push(tn);
                }
              }
            }
          }

          if (mergedNodes.length > 0) {
            return {
              linkKind: "call",
              dispatchKind: mergedNodes.length > 1 || anyPoly ? "interface" : "direct",
              declaredSymbolDisplay: firstLabel || memberName,
              targetNodes: this.sortTargetNodes(mergedNodes),
            };
          }
        }
      }

      const memberResolved = this.resolveMemberCallOnSingleType(recvType, memberName, callExpr);
      if (memberResolved && memberResolved.targetNodes.length > 0) {
        return memberResolved;
      }
    }

    // 6. Direct identifier / element access / IIFE call: `sendData(...)`, `callback(...)`, `handlers[id](...)`
    const carrierTargets = this.lookupDelegateTargets(callee);
    if (carrierTargets.length > 0) {
      return {
        linkKind: "call",
        dispatchKind: "delegate",
        declaredSymbolDisplay: this.formatCarrierLabel(callee),
        targetNodes: carrierTargets,
      };
    }

    const sig = checker.getResolvedSignature(callExpr);
    if (sig?.declaration) {
      const norm = this.normalizeDeclarationNode(sig.declaration);
      if (norm && this.isExecutableDeclaration(norm)) {
        return {
          linkKind: "call",
          dispatchKind: "direct",
          declaredSymbolDisplay: this.getQualifiedDisplayName(norm),
          targetNodes: [norm],
        };
      }
    }

    const sym = this.unwrapAliasSymbol(checker.getSymbolAtLocation(callee));
    const execDecl = this.findExecutableFromSymbol(sym);
    if (execDecl) {
      return {
        linkKind: "call",
        dispatchKind: "direct",
        declaredSymbolDisplay: this.getQualifiedDisplayName(execDecl),
        targetNodes: [execDecl],
      };
    }

    return null;
  }

  resolveNewExpression(newExpr, currentEnclosingTypeId = null) {
    const { checker } = this;
    const sig = checker.getResolvedSignature(newExpr);
    if (sig?.declaration) {
      const norm = this.normalizeDeclarationNode(sig.declaration);
      if (norm && this.isExecutableDeclaration(norm)) {
        return {
          linkKind: "call",
          dispatchKind: "direct",
          declaredSymbolDisplay: this.getQualifiedDisplayName(norm),
          targetNodes: [norm],
        };
      }
    }

    // Check if constructed class (or its base class) has an explicit constructor in workspace
    const constructedType = checker.getTypeAtLocation(newExpr);
    const clsDecl = this.getClassDeclarationFromType(constructedType);
    if (clsDecl && this.ctx.isInWorkspaceNode(clsDecl)) {
      const ctor = this.findInheritedConstructor(clsDecl);
      if (ctor) {
        return {
          linkKind: "call",
          dispatchKind: "direct",
          declaredSymbolDisplay: this.getQualifiedDisplayName(ctor),
          targetNodes: [ctor],
        };
      }
    }

    // No explicit constructor -> return `type` reference to the class itself so user can click `new ServerConfig()` to open `ServerConfig`!
    return this.resolveTypeReference(constructedType, currentEnclosingTypeId);
  }

  resolveJsxElement(jsxTagNode) {
    const { ts, checker } = this;
    const tagName = jsxTagNode.tagName;
    if (!tagName) return null;
    // Lowercase intrinsic HTML elements (`div`, `span`) -> ignore
    if (ts.isIdentifier(tagName) && /^[a-z]/.test(tagName.text)) {
      return null;
    }

    const sym = this.unwrapAliasSymbol(checker.getSymbolAtLocation(tagName));
    if (!sym) return null;

    const execDecl = this.findExecutableFromSymbol(sym);
    if (execDecl) {
      return {
        linkKind: "call",
        dispatchKind: "direct",
        declaredSymbolDisplay: this.getQualifiedDisplayName(execDecl),
        targetNodes: [execDecl],
      };
    }

    // Class component: resolve its `render` method or class definition
    for (const d of sym.getDeclarations?.() || []) {
      if (ts.isClassDeclaration(d) && this.ctx.isInWorkspaceNode(d)) {
        const renderMethod = d.members.find((m) => ts.isMethodDeclaration(m) && this.ctx.getPropertyOrMethodName(m) === "render" && m.body);
        if (renderMethod) {
          return {
            linkKind: "call",
            dispatchKind: "direct",
            declaredSymbolDisplay: this.getQualifiedDisplayName(renderMethod),
            targetNodes: [renderMethod],
          };
        }
        return {
          linkKind: "call",
          dispatchKind: "direct",
          declaredSymbolDisplay: this.getDisplayName(d),
          targetNodes: [d],
        };
      }
    }
    return null;
  }

  resolveMemberCallOnSingleType(recvType, memberName, callExpr) {
    const { ts, checker } = this;
    if (!recvType) return null;

    // Unwrap TypeParameter to its constraint if present (e.g., `TAppSession extends AppSessionBase`)
    if ((recvType.flags & ts.TypeFlags.TypeParameter) !== 0) {
      const constraint = checker.getBaseConstraintOfType(recvType);
      if (constraint) {
        return this.resolveMemberCallOnSingleType(constraint, memberName, callExpr);
      }
    }

    const propSym = this.unwrapAliasSymbol(recvType.getProperty?.(memberName));
    const sig = callExpr ? checker.getResolvedSignature(callExpr) : null;
    const sigDecl = sig?.declaration ? this.normalizeDeclarationNode(sig.declaration) : null;

    // Determine declaring container of the property/method
    const decls = propSym?.getDeclarations?.() || (sigDecl ? [sigDecl] : []);
    if (decls.length === 0) return null;

    const primaryDecl = this.normalizeDeclarationNode(decls[0]);
    const container = this.getEnclosingContainerNode(primaryDecl);

    // Case A: Interface or TypeAlias object literal (`interface ISessionTransport` / `type IHandler = { ... }`)
    if (
      (container && ts.isInterfaceDeclaration(container)) ||
      (primaryDecl && (ts.isMethodSignature(primaryDecl) || ts.isPropertySignature(primaryDecl)))
    ) {
      const ifaceLabel = container && container.name ? `${container.name.text}.${memberName}` : memberName;
      const impls = this.findInterfaceMemberImplementations(recvType, container, memberName);
      if (impls.length > 0) {
        return {
          linkKind: "call",
          dispatchKind: "interface",
          declaredSymbolDisplay: ifaceLabel,
          targetNodes: impls,
        };
      }
      return null;
    }

    // Case B: Class member (concrete, abstract, or overridden in subclasses)
    if (container && (ts.isClassDeclaration(container) || ts.isClassExpression(container))) {
      const isAbstractMember = this.hasModifier(primaryDecl, ts.SyntaxKind.AbstractKeyword);
      const recvClassDecl = this.getClassDeclarationFromType(recvType) || container;
      const impls = this.findClassPolymorphicImplementations(recvClassDecl, container, memberName, primaryDecl);

      if (impls.length > 0) {
        const declaredDisplay = `${container.name?.text || "Class"}.${memberName}`;
        let dispatchKind = "direct";
        if (isAbstractMember) {
          dispatchKind = "abstract";
        } else if (impls.length > 1 || (impls.length === 1 && impls[0] !== primaryDecl)) {
          dispatchKind = "override";
        }

        return {
          linkKind: "call",
          dispatchKind,
          declaredSymbolDisplay: declaredDisplay,
          targetNodes: impls,
        };
      }
    }

    // Case C: Namespace function or Object literal method (`PacketFrameParser.tryParseFrame(...)` or `consoleLogger.error(...)`)
    const execDecl = (sigDecl && this.isExecutableDeclaration(sigDecl) ? sigDecl : null) || this.findExecutableFromSymbol(propSym);
    if (execDecl) {
      return {
        linkKind: "call",
        dispatchKind: "direct",
        declaredSymbolDisplay: this.getQualifiedDisplayName(execDecl),
        targetNodes: [execDecl],
      };
    }

    return null;
  }

  findInterfaceMemberImplementations(interfaceType, interfaceDecl, memberName) {
    const results = [];
    const seenIds = new Set();

    const addNode = (n) => {
      const norm = this.normalizeDeclarationNode(n);
      if (norm && this.isExecutableDeclaration(norm)) {
        const id = this.getSymbolId(norm);
        if (!seenIds.has(id)) {
          seenIds.add(id);
          results.push(norm);
        }
      }
    };

    // 1. Check all concrete classes in workspace (both explicit `implements` AND TypeScript structural typing!)
    for (const cls of this.ctx.allClasses) {
      if (this.isAbstractClass(cls)) continue;
      if (!this.classImplementsOrMatchesInterface(cls, interfaceDecl, interfaceType, memberName)) {
        continue;
      }
      const memberImpl = this.findMostDerivedMemberInClass(cls, memberName);
      if (memberImpl) {
        addNode(memberImpl);
      }
    }

    // 2. Check object literal implementations (e.g. `const fileLogger: IServerLogger = { error(msg) { ... } }`)
    const objCandidates = this.ctx.objectLiteralsByMemberName.get(memberName) || [];
    for (const objInfo of objCandidates) {
      if (this.objectMatchesInterface(objInfo.node, interfaceDecl, interfaceType)) {
        const matchedProp = objInfo.callableProps.find((cp) => cp.name === memberName);
        if (matchedProp) {
          addNode(matchedProp.node);
        }
      }
    }

    return this.sortTargetNodes(results);
  }

  classImplementsOrMatchesInterface(clsNode, interfaceDecl, interfaceType, requiredMemberName = null) {
    const { ts, checker } = this;

    // Fast check 1: Explicit `implements` clause anywhere up the class hierarchy
    if (interfaceDecl && this.classExplicitlyImplements(clsNode, interfaceDecl)) {
      return true;
    }

    // Fast check 2: Structural typing check (only inspect classes that actually have `requiredMemberName` in hierarchy)
    if (requiredMemberName && !this.findMostDerivedMemberInClass(clsNode, requiredMemberName)) {
      return false;
    }

    if (!interfaceType) return false;

    try {
      const clsSym = clsNode.name ? checker.getSymbolAtLocation(clsNode.name) : clsNode.symbol;
      if (!clsSym) return false;
      const instanceType = checker.getDeclaredTypeOfSymbol(clsSym);
      if (!instanceType || (instanceType.flags & ts.TypeFlags.Any) !== 0) return false;

      // Guard against empty interfaces matching everything
      const ifaceProps = interfaceType.getProperties?.() || [];
      if (ifaceProps.length === 0) return false;

      if (typeof checker.isTypeAssignableTo === "function") {
        return checker.isTypeAssignableTo(instanceType, interfaceType);
      }
      // Fallback: check all interface property names exist on instanceType
      return ifaceProps.every((p) => Boolean(instanceType.getProperty(p.getName())));
    } catch {
      return false;
    }
  }

  objectMatchesInterface(objLitNode, interfaceDecl, interfaceType) {
    const { ts, checker } = this;

    // Check contextual type or parent variable type annotation first
    const contextual = checker.getContextualType(objLitNode);
    if (contextual && interfaceDecl) {
      const ctxSym = this.unwrapAliasSymbol(contextual.getSymbol?.() || contextual.aliasSymbol);
      if (ctxSym?.getDeclarations?.()?.includes(interfaceDecl)) {
        return true;
      }
    }

    let p = objLitNode.parent;
    while (p && (ts.isParenthesizedExpression(p) || ts.isAsExpression(p) || ts.isSatisfiesExpression?.(p))) {
      const targetTypeNode = p.type;
      if (targetTypeNode && interfaceDecl) {
        const t = checker.getTypeFromTypeNode(targetTypeNode);
        const tSym = this.unwrapAliasSymbol(t.getSymbol?.() || t.aliasSymbol);
        if (tSym?.getDeclarations?.()?.includes(interfaceDecl)) {
          return true;
        }
      }
      p = p.parent;
    }
    if (p && ts.isVariableDeclaration(p) && p.type && interfaceDecl) {
      const t = checker.getTypeFromTypeNode(p.type);
      const tSym = this.unwrapAliasSymbol(t.getSymbol?.() || t.aliasSymbol);
      if (tSym?.getDeclarations?.()?.includes(interfaceDecl)) {
        return true;
      }
    }

    if (!interfaceType) return false;
    try {
      const ifaceProps = interfaceType.getProperties?.() || [];
      if (ifaceProps.length === 0) return false;
      const objType = checker.getTypeAtLocation(objLitNode);
      if (typeof checker.isTypeAssignableTo === "function") {
        return checker.isTypeAssignableTo(objType, interfaceType);
      }
      return ifaceProps.every((prop) => Boolean(objType.getProperty(prop.getName())));
    } catch {
      return false;
    }
  }

  classExplicitlyImplements(clsNode, targetInterfaceDecl, visited = new Set()) {
    const { ts, checker } = this;
    if (!clsNode || visited.has(clsNode)) return false;
    visited.add(clsNode);

    for (const clause of clsNode.heritageClauses || []) {
      for (const exprType of clause.types) {
        const sym = this.unwrapAliasSymbol(checker.getSymbolAtLocation(exprType.expression));
        for (const d of sym?.getDeclarations?.() || []) {
          if (d === targetInterfaceDecl) return true;
          if (ts.isInterfaceDeclaration(d) && this.interfaceExtends(d, targetInterfaceDecl)) {
            return true;
          }
          if ((ts.isClassDeclaration(d) || ts.isClassExpression(d)) && this.classExplicitlyImplements(d, targetInterfaceDecl, visited)) {
            return true;
          }
        }
      }
    }
    return false;
  }

  interfaceExtends(ifaceDecl, targetIfaceDecl, visited = new Set()) {
    const { ts, checker } = this;
    if (!ifaceDecl || visited.has(ifaceDecl)) return false;
    if (ifaceDecl === targetIfaceDecl) return true;
    visited.add(ifaceDecl);

    for (const clause of ifaceDecl.heritageClauses || []) {
      for (const exprType of clause.types) {
        const sym = this.unwrapAliasSymbol(checker.getSymbolAtLocation(exprType.expression));
        for (const d of sym?.getDeclarations?.() || []) {
          if (d === targetIfaceDecl) return true;
          if (ts.isInterfaceDeclaration(d) && this.interfaceExtends(d, targetIfaceDecl, visited)) {
            return true;
          }
        }
      }
    }
    return false;
  }

  findClassPolymorphicImplementations(receiverClassDecl, declaringClassDecl, memberName, fallbackDecl) {
    const results = [];
    const seenIds = new Set();
    const filterRoot = receiverClassDecl || declaringClassDecl;

    let anyConcreteSubclassMatched = false;
    for (const candClass of this.ctx.allClasses) {
      if (this.isAbstractClass(candClass)) continue;
      if (filterRoot && !this.classInheritsFromOrEquals(candClass, filterRoot)) continue;

      anyConcreteSubclassMatched = true;
      const mostDerived = this.findMostDerivedMemberInClass(candClass, memberName);
      if (mostDerived && this.isExecutableDeclaration(mostDerived)) {
        const id = this.getSymbolId(mostDerived);
        if (!seenIds.has(id)) {
          seenIds.add(id);
          results.push(mostDerived);
        }
      }
    }

    if (!anyConcreteSubclassMatched && fallbackDecl && this.isExecutableDeclaration(fallbackDecl)) {
      results.push(fallbackDecl);
    }

    return this.sortTargetNodes(results);
  }

  findMostDerivedMemberInClass(clsNode, memberName, visited = new Set()) {
    const { ts } = this;
    if (!clsNode || visited.has(clsNode)) return null;
    visited.add(clsNode);

    for (const m of clsNode.members) {
      if (this.hasModifier(m, ts.SyntaxKind.AbstractKeyword)) continue;
      const name = this.ctx.getPropertyOrMethodName(m);
      if (name !== memberName) continue;
      if (this.isExecutableDeclaration(m)) {
        return this.normalizeDeclarationNode(m);
      }
    }

    const baseCls = this.getBaseClassDeclaration(clsNode);
    if (baseCls) {
      return this.findMostDerivedMemberInClass(baseCls, memberName, visited);
    }
    return null;
  }

  findInheritedConstructor(clsNode, visited = new Set()) {
    const { ts } = this;
    if (!clsNode || visited.has(clsNode)) return null;
    visited.add(clsNode);

    const ownCtor = clsNode.members.find((m) => ts.isConstructorDeclaration(m) && Boolean(m.body));
    if (ownCtor && this.ctx.isInWorkspaceNode(ownCtor)) {
      return ownCtor;
    }
    const baseCls = this.getBaseClassDeclaration(clsNode);
    return baseCls ? this.findInheritedConstructor(baseCls, visited) : null;
  }

  getBaseClassDeclaration(clsNode) {
    const { ts, checker } = this;
    for (const clause of clsNode.heritageClauses || []) {
      if (clause.token !== ts.SyntaxKind.ExtendsKeyword) continue;
      for (const exprType of clause.types) {
        const sym = this.unwrapAliasSymbol(checker.getSymbolAtLocation(exprType.expression));
        for (const d of sym?.getDeclarations?.() || []) {
          if (ts.isClassDeclaration(d) || ts.isClassExpression(d)) {
            return d;
          }
        }
      }
    }
    return null;
  }

  classInheritsFromOrEquals(candCls, targetBaseCls, visited = new Set()) {
    if (!candCls || !targetBaseCls || visited.has(candCls)) return false;
    if (candCls === targetBaseCls) return true;
    visited.add(candCls);

    const base = this.getBaseClassDeclaration(candCls);
    return base ? this.classInheritsFromOrEquals(base, targetBaseCls, visited) : false;
  }

  getClassDeclarationFromType(type) {
    const { ts } = this;
    if (!type) return null;
    const sym = this.unwrapAliasSymbol(type.getSymbol?.());
    for (const d of sym?.getDeclarations?.() || []) {
      if (ts.isClassDeclaration(d) || ts.isClassExpression(d)) {
        return d;
      }
    }
    return null;
  }

  isAbstractClass(clsNode) {
    return this.hasModifier(clsNode, this.ts.SyntaxKind.AbstractKeyword);
  }

  hasModifier(node, syntaxKind) {
    if (!node?.modifiers) return false;
    return node.modifiers.some((m) => m.kind === syntaxKind);
  }

  lookupDelegateTargets(calleeExpr) {
    const carrierKey = this.extractCarrierKeyFromExpr(calleeExpr);
    if (!carrierKey) return [];
    const set = this.delegateDirectTargets.get(carrierKey);
    if (!set || set.size === 0) return [];
    const valid = Array.from(set).filter((n) => this.isExecutableDeclaration(n));
    return this.sortTargetNodes(valid);
  }

  formatCarrierLabel(expr) {
    const { ts } = this;
    const clean = this.unwrapParensAndAssertions(expr);
    if (ts.isPropertyAccessExpression(clean)) {
      const left = clean.expression;
      if (left.kind === ts.SyntaxKind.ThisKeyword) {
        const clsName = this.getShortContainerName(clean);
        return clsName ? `${clsName}.${clean.name.text}` : clean.name.text;
      }
      return clean.getText(clean.getSourceFile()).trim();
    }
    return clean.getText(clean.getSourceFile()).trim();
  }

  findExecutableFromSymbol(rawSym) {
    const sym = this.unwrapAliasSymbol(rawSym);
    if (!sym) return null;
    for (const d of sym.getDeclarations?.() || []) {
      const norm = this.normalizeDeclarationNode(d);
      if (norm && this.isExecutableDeclaration(norm)) {
        return norm;
      }
    }
    return null;
  }

  // =========================================================================
  // 3. Local Type & Data-Member Reference Resolution (`type` & `member`)
  // =========================================================================

  resolveTypeReference(rawType, excludeSelfTypeId = null) {
    const { ts, checker } = this;
    const containerNodes = this.unwrapToWorkspaceTypeNodes(rawType);
    if (containerNodes.length === 0) return null;

    const targets = [];
    const seenIds = new Set();
    let anyInterfaceOrAbstract = false;
    const declaredLabel = this.getDisplayName(containerNodes[0]);

    const addTarget = (node) => {
      const norm = this.normalizeDeclarationNode(node);
      if (!norm || !this.ctx.isInWorkspaceNode(norm)) return;
      const id = this.getSymbolId(norm);
      if (id && id !== excludeSelfTypeId && !seenIds.has(id)) {
        seenIds.add(id);
        targets.push(norm);
      }
    };

    for (const decl of containerNodes) {
      if (ts.isInterfaceDeclaration(decl)) {
        anyInterfaceOrAbstract = true;
        const ifaceSym = decl.name ? checker.getSymbolAtLocation(decl.name) : decl.symbol;
        const ifaceType = ifaceSym ? checker.getDeclaredTypeOfSymbol(ifaceSym) : null;
        const concreteImpls = this.findConcreteTypeImplementationsOfInterface(decl, ifaceType);
        if (concreteImpls.length > 0) {
          for (const impl of concreteImpls) addTarget(impl);
        } else {
          addTarget(decl);
        }
      } else if ((ts.isClassDeclaration(decl) || ts.isClassExpression(decl)) && this.isAbstractClass(decl)) {
        anyInterfaceOrAbstract = true;
        addTarget(decl);
        const subs = this.findConcreteSubclasses(decl).slice(0, 5);
        for (const sub of subs) addTarget(sub);
      } else if (ts.isTypeAliasDeclaration(decl)) {
        // If TypeAlias is a union of concrete classes/interfaces (`type Transport = Tcp | Ws`), include both alias & concrete targets!
        const aliasType = checker.getTypeAtLocation(decl.name);
        if (aliasType?.isUnion()) {
          anyInterfaceOrAbstract = true;
          for (const part of aliasType.types) {
            const subNodes = this.unwrapToWorkspaceTypeNodes(part);
            for (const sn of subNodes) {
              if (ts.isInterfaceDeclaration(sn)) {
                const iSym = sn.name ? checker.getSymbolAtLocation(sn.name) : sn.symbol;
                const iType = iSym ? checker.getDeclaredTypeOfSymbol(iSym) : null;
                for (const ci of this.findConcreteTypeImplementationsOfInterface(sn, iType)) addTarget(ci);
              } else {
                addTarget(sn);
              }
            }
          }
        }
        if (targets.length === 0) {
          addTarget(decl);
        }
      } else {
        addTarget(decl);
      }
    }

    if (targets.length === 0) return null;

    return {
      linkKind: "type",
      dispatchKind: anyInterfaceOrAbstract ? "interface" : "type",
      declaredSymbolDisplay: declaredLabel,
      targetNodes: targets,
    };
  }

  findConcreteTypeImplementationsOfInterface(ifaceDecl, ifaceType) {
    const out = [];
    for (const cls of this.ctx.allClasses) {
      if (this.isAbstractClass(cls)) continue;
      if (this.classImplementsOrMatchesInterface(cls, ifaceDecl, ifaceType)) {
        out.push(cls);
      }
    }
    for (const objInfo of this.ctx.allObjectLiterals) {
      if (this.objectMatchesInterface(objInfo.node, ifaceDecl, ifaceType)) {
        out.push(this.normalizeDeclarationNode(objInfo.node));
      }
    }
    return this.sortTargetNodes(out);
  }

  findConcreteSubclasses(baseCls) {
    const out = [];
    for (const cls of this.ctx.allClasses) {
      if (cls !== baseCls && this.classInheritsFromOrEquals(cls, baseCls)) {
        out.push(cls);
      }
    }
    return out.sort((a, b) => {
      const aAbs = this.isAbstractClass(a) ? 0 : 1;
      const bAbs = this.isAbstractClass(b) ? 0 : 1;
      if (aAbs !== bAbs) return aAbs - bAbs;
      return this.getDisplayName(a).localeCompare(this.getDisplayName(b));
    });
  }

  resolveDataMemberReference(rawSym, exprNode, receiverType, currentEnclosingTypeId) {
    const { ts, checker } = this;
    const sym = this.unwrapAliasSymbol(rawSym);
    if (!sym) return null;

    const decls = (sym.getDeclarations?.() || []).filter((d) => this.ctx.isInWorkspaceNode(d));
    if (decls.length === 0) return null;

    const primaryDecl = decls[0];
    const isEnumMember = ts.isEnumMember(primaryDecl);
    const memberValueType = exprNode ? checker.getNonNullableType(checker.getTypeAtLocation(exprNode)) : null;

    const targets = [];
    const seenIds = new Set();
    const lineHints = {};
    let isPoly = false;

    const addTarget = (node, memberLine = null) => {
      const norm = this.normalizeDeclarationNode(node);
      if (!norm || !this.ctx.isInWorkspaceNode(norm)) return;
      const id = this.getSymbolId(norm);
      if (!id) return;
      if (memberLine != null) {
        lineHints[id] = memberLine;
      }
      if (id !== currentEnclosingTypeId && !seenIds.has(id)) {
        seenIds.add(id);
        targets.push(norm);
      }
    };

    // 1. If the member's value type is itself a workspace class/interface/enum (e.g. `this.config` -> `ServerConfig`), include it!
    if (!isEnumMember && memberValueType) {
      const vtResolved = this.resolveTypeReference(memberValueType, currentEnclosingTypeId);
      if (vtResolved) {
        if (vtResolved.dispatchKind === "interface") isPoly = true;
        for (const tn of vtResolved.targetNodes) {
          addTarget(tn, null);
        }
      }
    }

    // 2. Include concrete declaring class / interface implementations / enum with exact member line highlight!
    const container = this.getEnclosingContainerNode(primaryDecl);
    const memberName = sym.getName();

    if (container && ts.isInterfaceDeclaration(container)) {
      isPoly = true;
      const iSym = container.name ? checker.getSymbolAtLocation(container.name) : container.symbol;
      const iType = iSym ? checker.getDeclaredTypeOfSymbol(iSym) : null;
      const implTypes = this.findConcreteTypeImplementationsOfInterface(container, iType);
      if (implTypes.length > 0) {
        for (const impl of implTypes) {
          const implMemberLine = this.findMemberDeclarationLineInContainer(impl, memberName);
          addTarget(impl, implMemberLine);
        }
      } else {
        const sf = primaryDecl.getSourceFile();
        const ln = sf.getLineAndCharacterOfPosition(primaryDecl.getStart(sf)).line + 1;
        addTarget(container, ln);
      }
    } else if (container) {
      const sf = primaryDecl.getSourceFile();
      const ln = sf.getLineAndCharacterOfPosition(primaryDecl.getStart(sf)).line + 1;
      addTarget(container, ln);
    }

    if (targets.length === 0) return null;

    const containerName = container ? this.getDisplayName(container) : "";
    const shortDecl = containerName ? `${containerName}.${memberName}` : memberName;

    return {
      linkKind: "member",
      dispatchKind: isPoly ? "interface" : "member",
      declaredSymbolDisplay: shortDecl,
      targetNodes: targets,
      targetMemberLines: Object.keys(lineHints).length > 0 ? lineHints : null,
    };
  }

  findMemberDeclarationLineInContainer(containerNode, memberName) {
    const { ts } = this;
    const raw = ts.isVariableDeclaration(containerNode) && containerNode.initializer
      ? this.unwrapParensAndAssertions(containerNode.initializer)
      : containerNode;

    if (raw && (ts.isClassDeclaration(raw) || ts.isClassExpression(raw) || ts.isInterfaceDeclaration(raw))) {
      for (const m of raw.members) {
        if (this.ctx.getPropertyOrMethodName(m) === memberName) {
          const sf = m.getSourceFile();
          return sf.getLineAndCharacterOfPosition(m.getStart(sf)).line + 1;
        }
        // Check constructor parameter properties (`constructor(private readonly sendFunc: ...)`)
        if (ts.isConstructorDeclaration(m)) {
          for (const p of m.parameters) {
            if (ts.isIdentifier(p.name) && p.name.text === memberName) {
              const sf = p.getSourceFile();
              return sf.getLineAndCharacterOfPosition(p.getStart(sf)).line + 1;
            }
          }
        }
      }
    } else if (raw && ts.isObjectLiteralExpression(raw)) {
      for (const prop of raw.properties) {
        if (this.ctx.getPropertyOrMethodName(prop) === memberName) {
          const sf = prop.getSourceFile();
          return sf.getLineAndCharacterOfPosition(prop.getStart(sf)).line + 1;
        }
      }
    }
    return null;
  }

  unwrapToWorkspaceTypeNodes(rawType, visited = new Set()) {
    const { ts, checker } = this;
    const list = [];
    if (!rawType || visited.has(rawType)) return list;
    visited.add(rawType);

    const type = checker.getNonNullableType(rawType);
    if ((type.flags & (ts.TypeFlags.Any | ts.TypeFlags.Unknown | ts.TypeFlags.Never | ts.TypeFlags.Void | ts.TypeFlags.StringLike | ts.TypeFlags.NumberLike | ts.TypeFlags.BooleanLike | ts.TypeFlags.BigIntLike | ts.TypeFlags.ESSymbolLike)) !== 0 && !type.isEnumLiteral?.() && (type.flags & ts.TypeFlags.EnumLike) === 0) {
      return list;
    }

    // Unwrap Promise<T>, Array<T>, ReadonlyArray<T>, Set<T>, Map<K, V>
    const sym = this.unwrapAliasSymbol(type.aliasSymbol || type.getSymbol?.());
    const symName = sym?.getName?.() || "";
    if (["Array", "ReadonlyArray", "Promise", "Set", "Iterable", "AsyncIterable", "Observable"].includes(symName)) {
      const typeArgs = checker.getTypeArguments?.(type) || type.typeArguments || [];
      for (const ta of typeArgs) {
        list.push(...this.unwrapToWorkspaceTypeNodes(ta, visited));
      }
      return list;
    }
    if (["Map", "ReadonlyMap", "Record"].includes(symName)) {
      const typeArgs = checker.getTypeArguments?.(type) || type.typeArguments || [];
      if (typeArgs.length >= 2) {
        list.push(...this.unwrapToWorkspaceTypeNodes(typeArgs[1], visited));
      }
      return list;
    }

    if ((type.flags & ts.TypeFlags.TypeParameter) !== 0) {
      const constraint = checker.getBaseConstraintOfType(type);
      if (constraint) {
        list.push(...this.unwrapToWorkspaceTypeNodes(constraint, visited));
      }
      return list;
    }

    if (type.isUnion()) {
      // If union is an Enum itself (`enum PacketId`), keep the Enum declaration!
      if (type.aliasSymbol || (type.symbol && (type.symbol.flags & ts.SymbolFlags.Enum) !== 0)) {
        const enumSym = this.unwrapAliasSymbol(type.aliasSymbol || type.symbol);
        for (const d of enumSym?.getDeclarations?.() || []) {
          if (this.isTypeContainerDeclaration(d)) list.push(this.normalizeDeclarationNode(d));
        }
        if (list.length > 0) return list;
      }
      for (const part of type.types) {
        list.push(...this.unwrapToWorkspaceTypeNodes(part, visited));
      }
      return list;
    }

    // Prefer aliasSymbol if it's a workspace TypeAliasDeclaration
    if (type.aliasSymbol) {
      const aliasSym = this.unwrapAliasSymbol(type.aliasSymbol);
      for (const d of aliasSym?.getDeclarations?.() || []) {
        if (this.isTypeContainerDeclaration(d)) {
          list.push(this.normalizeDeclarationNode(d));
        }
      }
      if (list.length > 0) return list;
    }

    const mainSym = this.unwrapAliasSymbol(type.getSymbol?.());
    for (const d of mainSym?.getDeclarations?.() || []) {
      if (ts.isEnumMember(d) && d.parent && ts.isEnumDeclaration(d.parent) && this.ctx.isInWorkspaceNode(d.parent)) {
        list.push(d.parent);
      } else if (this.isTypeContainerDeclaration(d)) {
        list.push(this.normalizeDeclarationNode(d));
      }
    }

    return list;
  }

  sortTargetNodes(nodes) {
    return nodes.slice().sort((a, b) => {
      const qa = this.getQualifiedDisplayName(a);
      const qb = this.getQualifiedDisplayName(b);
      return qa.localeCompare(qb);
    });
  }
}
