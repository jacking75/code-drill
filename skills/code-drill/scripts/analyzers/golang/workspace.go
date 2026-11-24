package main

import (
	"bufio"
	"fmt"
	"go/ast"
	"go/importer"
	"go/parser"
	"go/token"
	"go/types"
	"os"
	"path/filepath"
	"runtime"
	"sort"
	"strings"
)

var excludedDirs = map[string]bool{
	"vendor":       true,
	".git":         true,
	"node_modules": true,
	".code-drill":  true,
	"bin":          true,
	"obj":          true,
	".vs":          true,
	".idea":        true,
	"dist":         true,
	"build":        true,
}

type PackageUnit struct {
	ImportPath string
	PkgName    string
	Dir        string
	FilePaths  []string
	ASTFiles   []*ast.File
	TypesPkg   *types.Package
	TypesInfo  *types.Info
	Imports    []string
}

type NamedTypeEntry struct {
	TypeName  *types.TypeName
	Named     *types.Named
	TypeSpec  *ast.TypeSpec
	GenDecl   *ast.GenDecl
	PkgUnit   *PackageUnit
	IsIface   bool
	IfaceType *types.Interface
}

type FuncEntry struct {
	FuncObj  *types.Func
	FuncDecl *ast.FuncDecl
	PkgUnit  *PackageUnit
}

type ConstBlockEntry struct {
	GenDecl *ast.GenDecl
	PkgUnit *PackageUnit
}

type WorkspaceContext struct {
	RootPath         string
	Fset             *token.FileSet
	PackagesByImport map[string]*PackageUnit
	PackagesOrdered  []*PackageUnit
	FileToPkg        map[string]*PackageUnit
	FileLinesCache   map[string][]string

	AllNamedTypes []*NamedTypeEntry
	AllFuncs      []*FuncEntry
	TypeSpecMap   map[*types.TypeName]*NamedTypeEntry
	FuncDeclMap   map[*types.Func]*FuncEntry
	ConstDeclMap  map[*types.Const]*ConstBlockEntry
}

func normalizeFileKey(p string) string {
	abs, err := filepath.Abs(p)
	if err != nil {
		abs = p
	}
	slashed := filepath.ToSlash(abs)
	if runtime.GOOS == "windows" {
		return strings.ToLower(slashed)
	}
	return slashed
}

func toForwardSlashes(p string) string {
	abs, err := filepath.Abs(p)
	if err != nil {
		return filepath.ToSlash(p)
	}
	return filepath.ToSlash(abs)
}

func LoadWorkspace(targetPath string, includeTests bool) (*WorkspaceContext, error) {
	absTarget, err := filepath.Abs(targetPath)
	if err != nil {
		return nil, err
	}
	info, err := os.Stat(absTarget)
	if err != nil {
		return nil, fmt.Errorf("target path not found: %s", targetPath)
	}

	rootDir := absTarget
	if !info.IsDir() {
		if strings.HasSuffix(strings.ToLower(absTarget), "_test.go") {
			includeTests = true
		}
		startDir := filepath.Dir(absTarget)
		if modDir := findNearestGoModOrWorkDir(startDir); modDir != "" {
			rootDir = modDir
		} else {
			rootDir = startDir
		}
	}

	modMap := discoverGoModules(rootDir)
	pkgDirs, err := collectGoPackageDirs(rootDir, includeTests)
	if err != nil {
		return nil, err
	}

	fset := token.NewFileSet()
	pkgsByImport := make(map[string]*PackageUnit)
	fileToPkg := make(map[string]*PackageUnit)

	// Sorted directory keys for deterministic package ordering
	var dirKeys []string
	for dir := range pkgDirs {
		dirKeys = append(dirKeys, dir)
	}
	sort.Strings(dirKeys)

	for _, dir := range dirKeys {
		files := pkgDirs[dir]
		sort.Strings(files)

		importPath := computeImportPath(dir, rootDir, modMap)
		var astFiles []*ast.File
		var validPaths []string
		var chosenPkgName string
		importSet := make(map[string]bool)

		for _, fp := range files {
			srcBytes, readErr := os.ReadFile(fp)
			if readErr != nil {
				continue
			}
			af, parseErr := parser.ParseFile(fset, fp, srcBytes, parser.ParseComments)
			if af == nil && parseErr != nil {
				continue
			}
			pkgName := af.Name.Name
			if strings.HasSuffix(pkgName, "_test") && !includeTests {
				continue
			}
			if chosenPkgName == "" {
				chosenPkgName = pkgName
			} else if pkgName != chosenPkgName {
				// Keep single coherent package per directory (e.g. skip external `_test` package if mixed)
				continue
			}

			astFiles = append(astFiles, af)
			validPaths = append(validPaths, fp)
			for _, imp := range af.Imports {
				impPath := strings.Trim(imp.Path.Value, `"`)
				if impPath != "" {
					importSet[impPath] = true
				}
			}
		}

		if len(astFiles) == 0 {
			continue
		}

		var imports []string
		for imp := range importSet {
			imports = append(imports, imp)
		}
		sort.Strings(imports)

		unit := &PackageUnit{
			ImportPath: importPath,
			PkgName:    chosenPkgName,
			Dir:        dir,
			FilePaths:  validPaths,
			ASTFiles:   astFiles,
			Imports:    imports,
		}
		pkgsByImport[importPath] = unit
		for _, vp := range validPaths {
			fileToPkg[normalizeFileKey(vp)] = unit
		}
	}

	orderedUnits := topoSortPackages(pkgsByImport)

	// Type-check packages in topological order with workspace + stdlib + resilient stub importer
	imp := &workspaceImporter{
		fset:         fset,
		pkgsByImport: pkgsByImport,
		stdImporter:  importer.Default(),
		stubCache:    make(map[string]*types.Package),
	}

	for _, unit := range orderedUnits {
		tInfo := &types.Info{
			Types:      make(map[ast.Expr]types.TypeAndValue),
			Defs:       make(map[*ast.Ident]types.Object),
			Uses:       make(map[*ast.Ident]types.Object),
			Implicits:  make(map[ast.Node]types.Object),
			Selections: make(map[*ast.SelectorExpr]*types.Selection),
			Scopes:     make(map[ast.Node]*types.Scope),
		}
		if hasGo122Instances(tInfo) {
			initInstancesMap(tInfo)
		}

		conf := types.Config{
			Importer:                 imp,
			IgnoreFuncBodies:         false,
			DisableUnusedImportCheck: true,
			FakeImportC:              true,
			Error: func(_ error) {
				// Keep checking resiliently even if third-party unvendored dependencies have missing symbols
			},
		}

		tPkg, _ := conf.Check(unit.ImportPath, fset, unit.ASTFiles, tInfo)
		if tPkg == nil {
			tPkg = types.NewPackage(unit.ImportPath, unit.PkgName)
		}
		unit.TypesPkg = tPkg
		unit.TypesInfo = tInfo
	}

	ctx := &WorkspaceContext{
		RootPath:         rootDir,
		Fset:             fset,
		PackagesByImport: pkgsByImport,
		PackagesOrdered:  orderedUnits,
		FileToPkg:        fileToPkg,
		FileLinesCache:   make(map[string][]string),
		TypeSpecMap:      make(map[*types.TypeName]*NamedTypeEntry),
		FuncDeclMap:      make(map[*types.Func]*FuncEntry),
		ConstDeclMap:     make(map[*types.Const]*ConstBlockEntry),
	}
	ctx.indexDeclarations()
	return ctx, nil
}

func hasGo122Instances(_ *types.Info) bool {
	return true
}

func initInstancesMap(tInfo *types.Info) {
	tInfo.Instances = make(map[*ast.Ident]types.Instance)
}

type workspaceImporter struct {
	fset         *token.FileSet
	pkgsByImport map[string]*PackageUnit
	stdImporter  types.Importer
	stubCache    map[string]*types.Package
}

func (wi *workspaceImporter) Import(path string) (*types.Package, error) {
	if unit, ok := wi.pkgsByImport[path]; ok && unit.TypesPkg != nil {
		return unit.TypesPkg, nil
	}
	if pkg, err := wi.stdImporter.Import(path); err == nil && pkg != nil {
		return pkg, nil
	}
	if stub, ok := wi.stubCache[path]; ok {
		return stub, nil
	}
	parts := strings.Split(path, "/")
	guessName := parts[len(parts)-1]
	guessName = strings.TrimPrefix(guessName, "go-")
	guessName = strings.ReplaceAll(guessName, "-", "_")
	stub := types.NewPackage(path, guessName)
	stub.MarkComplete()
	wi.stubCache[path] = stub
	return stub, nil
}

func (ctx *WorkspaceContext) indexDeclarations() {
	for _, unit := range ctx.PackagesOrdered {
		for _, af := range unit.ASTFiles {
			for _, decl := range af.Decls {
				switch d := decl.(type) {
				case *ast.GenDecl:
					if d.Tok == token.TYPE {
						for _, spec := range d.Specs {
							ts, ok := spec.(*ast.TypeSpec)
							if !ok || ts.Name == nil {
								continue
							}
							obj := unit.TypesInfo.Defs[ts.Name]
							tn, ok := obj.(*types.TypeName)
							if !ok {
								continue
							}
							named, _ := tn.Type().(*types.Named)
							iface, isIface := tn.Type().Underlying().(*types.Interface)
							entry := &NamedTypeEntry{
								TypeName:  tn,
								Named:     named,
								TypeSpec:  ts,
								GenDecl:   d,
								PkgUnit:   unit,
								IsIface:   isIface,
								IfaceType: iface,
							}
							ctx.AllNamedTypes = append(ctx.AllNamedTypes, entry)
							ctx.TypeSpecMap[tn] = entry
						}
					} else if d.Tok == token.CONST {
						cbEntry := &ConstBlockEntry{
							GenDecl: d,
							PkgUnit: unit,
						}
						for _, spec := range d.Specs {
							vs, ok := spec.(*ast.ValueSpec)
							if !ok {
								continue
							}
							for _, ident := range vs.Names {
								if cObj, ok := unit.TypesInfo.Defs[ident].(*types.Const); ok {
									ctx.ConstDeclMap[cObj] = cbEntry
								}
							}
						}
					}
				case *ast.FuncDecl:
					if d.Name == nil {
						continue
					}
					if fnObj, ok := unit.TypesInfo.Defs[d.Name].(*types.Func); ok {
						fe := &FuncEntry{
							FuncObj:  fnObj,
							FuncDecl: d,
							PkgUnit:  unit,
						}
						ctx.AllFuncs = append(ctx.AllFuncs, fe)
						ctx.FuncDeclMap[fnObj] = fe
					}
				}
			}
		}
	}
}

func (ctx *WorkspaceContext) IsInWorkspacePos(pos token.Pos) bool {
	if !pos.IsValid() {
		return false
	}
	f := ctx.Fset.File(pos)
	if f == nil {
		return false
	}
	_, ok := ctx.FileToPkg[normalizeFileKey(f.Name())]
	return ok
}

func (ctx *WorkspaceContext) IsInWorkspaceObj(obj types.Object) bool {
	if obj == nil {
		return false
	}
	return ctx.IsInWorkspacePos(obj.Pos())
}

func (ctx *WorkspaceContext) GetRelativePath(fullPath string) string {
	rel, err := filepath.Rel(ctx.RootPath, fullPath)
	if err != nil || strings.HasPrefix(rel, "..") {
		return toForwardSlashes(fullPath)
	}
	return filepath.ToSlash(rel)
}

func (ctx *WorkspaceContext) GetFileLines(fullPath string) []string {
	key := normalizeFileKey(fullPath)
	if cached, ok := ctx.FileLinesCache[key]; ok {
		return cached
	}
	raw, err := os.ReadFile(fullPath)
	if err != nil {
		return nil
	}
	text := strings.ReplaceAll(string(raw), "\r\n", "\n")
	lines := strings.Split(text, "\n")
	ctx.FileLinesCache[key] = lines
	return lines
}

func findNearestGoModOrWorkDir(startDir string) string {
	cur := startDir
	bestMod := ""
	for {
		if fileExists(filepath.Join(cur, "go.work")) {
			return cur
		}
		if bestMod == "" && fileExists(filepath.Join(cur, "go.mod")) {
			bestMod = cur
		}
		parent := filepath.Dir(cur)
		if parent == cur {
			break
		}
		cur = parent
	}
	return bestMod
}

func fileExists(p string) bool {
	st, err := os.Stat(p)
	return err == nil && !st.IsDir()
}

type goModSpec struct {
	ModDir     string
	ModulePath string
}

func discoverGoModules(rootDir string) []goModSpec {
	var specs []goModSpec
	_ = filepath.WalkDir(rootDir, func(path string, d os.DirEntry, err error) error {
		if err != nil {
			return nil
		}
		if d.IsDir() {
			if path != rootDir && excludedDirs[d.Name()] {
				return filepath.SkipDir
			}
			return nil
		}
		if d.Name() == "go.mod" {
			if modPath := parseModulePathFromGoMod(path); modPath != "" {
				specs = append(specs, goModSpec{
					ModDir:     filepath.Dir(path),
					ModulePath: modPath,
				})
			}
		}
		return nil
	})

	// Also check enclosing parent go.mod if rootDir is a subpackage inside a larger module
	if len(specs) == 0 {
		if parentModDir := findNearestGoModOrWorkDir(rootDir); parentModDir != "" {
			modFile := filepath.Join(parentModDir, "go.mod")
			if modPath := parseModulePathFromGoMod(modFile); modPath != "" {
				specs = append(specs, goModSpec{
					ModDir:     parentModDir,
					ModulePath: modPath,
				})
			}
		}
	}

	sort.Slice(specs, func(i, j int) bool {
		return len(specs[i].ModDir) > len(specs[j].ModDir)
	})
	return specs
}

func parseModulePathFromGoMod(goModPath string) string {
	f, err := os.Open(goModPath)
	if err != nil {
		return ""
	}
	defer f.Close()

	scanner := bufio.NewScanner(f)
	for scanner.Scan() {
		line := strings.TrimSpace(scanner.Text())
		if idx := strings.Index(line, "//"); idx >= 0 {
			line = strings.TrimSpace(line[:idx])
		}
		if strings.HasPrefix(line, "module ") {
			rest := strings.TrimSpace(strings.TrimPrefix(line, "module "))
			return strings.Trim(rest, `"`)
		}
	}
	return ""
}

func computeImportPath(pkgDir string, rootDir string, mods []goModSpec) string {
	normPkg := normalizeFileKey(pkgDir)
	for _, m := range mods {
		normMod := normalizeFileKey(m.ModDir)
		if normPkg == normMod {
			return m.ModulePath
		}
		if strings.HasPrefix(normPkg, normMod+"/") {
			rel, err := filepath.Rel(m.ModDir, pkgDir)
			if err == nil {
				return m.ModulePath + "/" + filepath.ToSlash(rel)
			}
		}
	}
	rel, err := filepath.Rel(rootDir, pkgDir)
	if err != nil || rel == "." {
		return filepath.Base(rootDir)
	}
	return filepath.Base(rootDir) + "/" + filepath.ToSlash(rel)
}

func collectGoPackageDirs(rootDir string, includeTests bool) (map[string][]string, error) {
	result := make(map[string][]string)
	err := filepath.WalkDir(rootDir, func(path string, d os.DirEntry, walkErr error) error {
		if walkErr != nil {
			return nil
		}
		if d.IsDir() {
			name := d.Name()
			if path != rootDir && (excludedDirs[name] || strings.HasPrefix(name, ".") || (name == "testdata" && normalizeFileKey(rootDir) != normalizeFileKey(path))) {
				return filepath.SkipDir
			}
			return nil
		}

		lower := strings.ToLower(d.Name())
		if !strings.HasSuffix(lower, ".go") {
			return nil
		}
		if !includeTests && strings.HasSuffix(lower, "_test.go") {
			return nil
		}

		dir := filepath.Dir(path)
		result[dir] = append(result[dir], path)
		return nil
	})
	return result, err
}

func topoSortPackages(pkgs map[string]*PackageUnit) []*PackageUnit {
	var ordered []*PackageUnit
	state := make(map[string]int) // 0=unvisited, 1=visiting, 2=visited

	var keys []string
	for k := range pkgs {
		keys = append(keys, k)
	}
	sort.Strings(keys)

	var visit func(imp string)
	visit = func(imp string) {
		unit, ok := pkgs[imp]
		if !ok {
			return
		}
		if state[imp] == 1 || state[imp] == 2 {
			return
		}
		state[imp] = 1
		for _, dep := range unit.Imports {
			visit(dep)
		}
		state[imp] = 2
		ordered = append(ordered, unit)
	}

	for _, k := range keys {
		visit(k)
	}
	return ordered
}
