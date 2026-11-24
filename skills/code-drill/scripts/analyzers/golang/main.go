package main

import (
	"bytes"
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"strconv"
	"strings"
)

func main() {
	args := os.Args[1:]
	if len(args) == 0 || args[0] == "-h" || args[0] == "--help" || args[0] == "help" {
		printUsage()
		os.Exit(0)
	}

	cmd := strings.ToLower(args[0])
	var code int
	switch cmd {
	case "search":
		code = runSearch(args[1:])
	case "extract":
		code = runExtract(args[1:])
	default:
		fmt.Fprintf(os.Stderr, "Unknown command '%s'. Expected 'search' or 'extract'.\n", cmd)
		code = 1
	}
	os.Exit(code)
}

func runSearch(args []string) int {
	root, _ := os.Getwd()
	query := "*"
	kind := "all"
	limit := 60
	outputPath := ""

	for i := 0; i < len(args); i++ {
		switch args[i] {
		case "--root", "--target":
			v, err := requireVal(args, &i)
			if err != nil {
				return fail(err)
			}
			root = v
		case "--query", "-q":
			v, err := requireVal(args, &i)
			if err != nil {
				return fail(err)
			}
			query = v
		case "--kind":
			v, err := requireVal(args, &i)
			if err != nil {
				return fail(err)
			}
			kind = strings.ToLower(v)
		case "--limit":
			v, err := requireVal(args, &i)
			if err != nil {
				return fail(err)
			}
			if parsed, pErr := strconv.Atoi(v); pErr == nil {
				limit = parsed
			}
		case "--output", "-o":
			v, err := requireVal(args, &i)
			if err != nil {
				return fail(err)
			}
			outputPath = v
		}
	}

	ctx, err := LoadWorkspace(root, false)
	if err != nil {
		return fail(err)
	}
	resolver := NewSymbolResolver(ctx)
	extractor := NewCallExtractor(ctx, resolver)
	resp := extractor.SearchSymbols(query, kind, limit)

	if err := writeJSONOutput(resp, outputPath); err != nil {
		return fail(err)
	}
	return 0
}

func runExtract(args []string) int {
	root, _ := os.Getwd()
	var entries []string
	title := ""
	userQuery := ""
	outputPath := ""

	for i := 0; i < len(args); i++ {
		switch args[i] {
		case "--root", "--target":
			v, err := requireVal(args, &i)
			if err != nil {
				return fail(err)
			}
			root = v
		case "--entry", "-e":
			v, err := requireVal(args, &i)
			if err != nil {
				return fail(err)
			}
			entries = append(entries, v)
		case "--title":
			v, err := requireVal(args, &i)
			if err != nil {
				return fail(err)
			}
			title = v
		case "--query":
			v, err := requireVal(args, &i)
			if err != nil {
				return fail(err)
			}
			userQuery = v
		case "--output", "-o":
			v, err := requireVal(args, &i)
			if err != nil {
				return fail(err)
			}
			outputPath = v
		}
	}

	if len(entries) == 0 {
		return fail(fmt.Errorf("at least one '--entry <Struct.Method | Func | file.go:Line | Struct>' argument is required"))
	}

	includeTests := false
	for _, e := range entries {
		if strings.Contains(strings.ToLower(e), "_test.go") {
			includeTests = true
		}
	}

	ctx, err := LoadWorkspace(root, includeTests)
	if err != nil {
		return fail(err)
	}
	resolver := NewSymbolResolver(ctx)
	extractor := NewCallExtractor(ctx, resolver)
	graph, err := extractor.ExtractFlowGraph(entries, title, userQuery)
	if err != nil {
		return fail(err)
	}

	if err := writeJSONOutput(graph, outputPath); err != nil {
		return fail(err)
	}
	return 0
}

func writeJSONOutput(val any, outputPath string) error {
	var buf bytes.Buffer
	enc := json.NewEncoder(&buf)
	enc.SetEscapeHTML(false)
	enc.SetIndent("", "  ")
	if err := enc.Encode(val); err != nil {
		return err
	}

	if strings.TrimSpace(outputPath) != "" {
		absOut, err := filepath.Abs(outputPath)
		if err != nil {
			return err
		}
		if err := os.MkdirAll(filepath.Dir(absOut), 0o755); err != nil {
			return err
		}
		if err := os.WriteFile(absOut, buf.Bytes(), 0o644); err != nil {
			return err
		}
		fmt.Printf("Wrote output to %s\n", absOut)
		return nil
	}

	os.Stdout.Write(buf.Bytes())
	return nil
}

func requireVal(args []string, i *int) (string, error) {
	if *i+1 >= len(args) {
		return "", fmt.Errorf("missing value after '%s'", args[*i])
	}
	*i++
	return args[*i], nil
}

func fail(err error) int {
	fmt.Fprintf(os.Stderr, "[CodeDrill.GoAnalyzer Error] %v\n", err)
	return 1
}

func printUsage() {
	fmt.Println(`CodeDrill Go Analyzer (go/ast + go/types)
Usage:
  search  --root <dir|go.mod|file.go> [--query <keyword>] [--kind all|method|class] [--limit 60] [--output <file.json>]
  extract --root <dir|go.mod|file.go> --entry <Struct.Method|Func|file.go:Line|Struct> [--entry ...] [--title <str>] [--query <str>] [--output <file.json>]`)
}
