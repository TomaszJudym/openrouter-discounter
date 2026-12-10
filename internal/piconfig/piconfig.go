// Package piconfig keeps the local pi agent pointed at the best-deal
// preset models. It merge-writes two files in the agent dir:
//
//   - models.json: two explicit providers — openrouter (the OpenRouter API,
//     key "$OPENROUTER_API_KEY") carrying one "@preset/<slug>" entry per
//     managed slug, and darkbloom (the Darkbloom API, key
//     "$DARKBLOOM_API_KEY") carrying the same slots under the real Darkbloom
//     model id the direct selection picked;
//   - settings.json: subagents.agentOverrides per builtin pi-subagents
//     agent, naming exactly one fully-qualified model —
//     "openrouter/@preset/<slug>" or "darkbloom/<real-id>" — whichever side
//     has the cheaper top pinnable row (ties and single-side slots go to
//     openrouter); subagents.defaultModel and .defaultProvider follow the
//     worker's slot. An openrouter-routed agent carries no systemPrompt (the
//     preset applies it server-side); a darkbloom-routed agent carries the
//     slot's role prompt there, because Darkbloom has no presets to send it.
//
// Every choice is made here, at emit time: pi-subagents resolves one model
// per launch and errors surface; nothing falls back across providers.
//
// Merge-write never clobbers unmanaged keys: existing provider blocks,
// model entries and settings keys are kept, and only entries this package
// owns (marked managedBy) are replaced. Files are written atomically and
// skipped entirely when the rendered content is unchanged. No secret value
// is ever written: API keys are "$NAME" environment interpolations.
package piconfig

import (
	"bytes"
	"encoding/json"
	"errors"
	"fmt"
	"math"
	"os"
	"path/filepath"

	"github.com/tomaszjudym/openrouter-discounter/internal/discounts"
	"github.com/tomaszjudym/openrouter-discounter/internal/pipeline"
	"github.com/tomaszjudym/openrouter-discounter/internal/preset"
	"github.com/tomaszjudym/openrouter-discounter/internal/rank"
)

// managedBy marks every generated block, so a later run can tell its own
// entries from the user's and replace only its own.
const managedBy = "openrouter-discounter"

// orSector maps a managed slug to the rank sector string its rows are
// listed under: preset.Slugs inverted. admech-code ranks in the existing
// code sector; the seven admech-code-* sectors carry the slug as their own
// sector name. Both sides (OpenRouter and Darkbloom-direct) use the same
// sector layout.
var orSector = func() map[string]string {
	m := make(map[string]string, len(preset.Slugs))
	for sec, slug := range preset.Slugs {
		m[slug] = string(sec)
	}
	return m
}()

// agentFor maps the pi-subagents builtin agent to its preset slug, exactly
// the settings.json subagents.agentOverrides wiring.
var agentFor = map[string]string{
	"worker":           "admech-code",
	"oracle":           "admech-code-oracle",
	"reviewer":         "admech-code-reviewer",
	"researcher":       "admech-code-researcher",
	"evidence-auditor": "admech-code-auditor",
	"delegate":         "admech-code-delegate",
	"scout":            "admech-code-scout",
}

// reasoningSlugs are the models pi must treat as thinking-capable.
var reasoningSlugs = map[string]bool{
	"admech-code-oracle":     true,
	"admech-code-reviewer":   true,
	"admech-code-researcher": true,
}

const (
	presetPrefix         = "@preset/"
	defaultContextWindow = 262144
	oracleContextWindow  = 1050000

	// maxOutputTokens is the maxTokens field on every darkbloom model entry.
	// pi's provider composer defaults a model without maxTokens to 16384,
	// and replies died at that default long before the model's own cap:
	// glm-5.3-flash allows 65536 output tokens (max_output_length in
	// api.darkbloom.dev/v1/models) and honours the client's max_tokens
	// exactly. The openrouter entries stay uncapped: there the preset's own
	// config governs the request.
	maxOutputTokens = 65536

	openrouterProvider = "openrouter"
	darkbloomProvider  = "darkbloom"
	openrouterBase     = "https://openrouter.ai/api/v1"
	darkbloomBase      = "https://api.darkbloom.dev/v1"
	completionsAPI     = "openai-completions"
	// The apiKey values are environment interpolations, never secret values:
	// pi resolves them from the client's own environment at request time.
	openrouterKeyEnv = "$OPENROUTER_API_KEY"
	darkbloomKeyEnv  = "$DARKBLOOM_API_KEY"

	modelsFile   = "models.json"
	settingsFile = "settings.json"
	filePerm     = 0600
	roundTo      = 4 // decimals of USD per Mtok in the emitted cost
)

// Result reports which files a run wrote (or, for DryRun, would write).
type Result struct {
	Changed []string
}

// slot is one managed slug's models.json entry on one provider.
type slot struct {
	// id is what pi requests on that provider: "@preset/<slug>" on
	// openrouter, the real Darkbloom model id on darkbloom.
	id   string
	cost map[string]any
}

// ok reports whether the provider's selection has a pinnable row for the
// slot.
func (s slot) ok() bool { return s.id != "" }

// pick is one managed slug: its entry on each provider and the explicit
// provider choice for the agent override.
type pick struct {
	slug string
	or   slot // openrouter entry, "@preset/<slug>"
	db   slot // darkbloom entry, real Darkbloom model id
	// provider is the override side: openrouterProvider or
	// darkbloomProvider. model is the fully-qualified "provider/id".
	provider, model string
}

// Emit renders and writes both files under dir, the pi agent dir
// (~/.pi/agent). Files whose content is unchanged are left alone and omitted
// from Result.Changed.
func Emit(dir string, res pipeline.Result) (Result, error) {
	return emit(dir, res, true)
}

// DryRun renders both files without writing anything, reporting which files
// would change.
func DryRun(dir string, res pipeline.Result) (Result, error) {
	return emit(dir, res, false)
}

// Overrides maps each pi-subagents agent to the model id the run selected,
// so callers can show the decision without parsing settings.json.
func Overrides(res pipeline.Result) map[string]string {
	ps := picks(res)
	out := make(map[string]string, len(agentFor))
	for agent, slug := range agentFor {
		if p, ok := ps[slug]; ok {
			out[agent] = p.model
		}
	}
	return out
}

// emit is Emit and DryRun. Picks with no priced row on either side are
// skipped: no entry is generated and any existing entry and override are
// left untouched (stale but working, never a broken reference). A dry run
// (apply false) is write-free down to the agent dir, which it does not
// create.
func emit(dir string, res pipeline.Result, apply bool) (Result, error) {
	ps := picks(res)

	if apply {
		if err := os.MkdirAll(dir, 0o700); err != nil {
			return Result{}, fmt.Errorf("agent dir %s: %w", dir, err)
		}
	}
	var out Result
	if err := emitModels(dir, ps, apply, &out); err != nil {
		return Result{}, err
	}
	if err := emitSettings(dir, ps, apply, &out); err != nil {
		return Result{}, err
	}
	return out, nil
}

// picks applies the explicit provider choice per managed slug: the cheaper
// top pinnable row wins, ties prefer OpenRouter. A side without a pinnable
// row loses; a slug with no pinnable rows on either side is dropped. Both
// entries are still carried when both sides have a row, so models.json stays
// fully populated on each provider.
func picks(res pipeline.Result) map[string]pick {
	slugs := preset.ManagedSlugs()
	ps := make(map[string]pick, len(slugs))
	for _, slug := range slugs {
		sector := orSector[slug]
		orRow, hasOR := topPresetRow(res.OpenRouter, sector)
		dbRow, hasDB := topPresetRow(res.Direct, sector)
		p := pick{slug: slug}
		if hasOR {
			p.or = slot{id: presetPrefix + slug, cost: costFromRow(orRow)}
		}
		if hasDB {
			// The direct row's endpoint is the db:<real Darkbloom id> tag.
			if id, ok := discounts.DirectID(dbRow.Endpoint); ok {
				p.db = slot{id: id, cost: costFromRow(dbRow)}
			}
		}
		switch {
		case p.db.ok() && (!p.or.ok() || dbRow.Price < orRow.Price):
			p.provider, p.model = darkbloomProvider, darkbloomProvider+"/"+p.db.id
		case p.or.ok():
			p.provider, p.model = openrouterProvider, openrouterProvider+"/"+p.or.id
		default:
			continue
		}
		ps[slug] = p
	}
	return ps
}

// topPresetRow returns the first row the preset can actually pin.
func topPresetRow(sectors []rank.SectorResult, sector string) (rank.Row, bool) {
	for _, sr := range sectors {
		if string(sr.Sector) == sector && len(sr.Rows) > 0 {
			rows := preset.Picks(sr.Rows)
			if len(rows) > 0 {
				return rows[0], true
			}
		}
	}
	return rank.Row{}, false
}

// costFromRow derives the pi cost object from the winning row. The picked
// offer's per-rate prices (prompt/completion/cacheRead/cacheWrite) are not
// reachable from pipeline.Result yet, so every rate is the row's blended
// USD per Mtok: pi's cost display then matches the reported blended price.
// Integration swaps this body for the real per-Mtok rates; call sites stay
// behind it.
func costFromRow(row rank.Row) map[string]any {
	p := math.Round(row.Price*math.Pow10(roundTo)) / math.Pow10(roundTo)
	return map[string]any{"input": p, "output": p, "cacheRead": p, "cacheWrite": p}
}

// modelEntry is one generated models.json entry for the slot on provider.
func modelEntry(p pick, provider string) map[string]any {
	s := p.or
	if provider == darkbloomProvider {
		s = p.db
	}
	cw := defaultContextWindow
	if p.slug == "admech-code-oracle" {
		cw = oracleContextWindow
	}
	entry := map[string]any{
		"id":            s.id,
		"managedBy":     managedBy,
		"contextWindow": cw,
		"cost":          s.cost,
	}
	if reasoningSlugs[p.slug] {
		entry["reasoning"] = true
	}
	if provider == darkbloomProvider {
		entry["maxTokens"] = maxOutputTokens
	}
	return entry
}

// emitModels merge-writes models.json: both provider blocks are emitted
// (creating a missing one with the fields pi needs), the openrouter provider
// gains one "@preset/<slug>" entry per OpenRouter pick and the darkbloom
// provider one real-model-id entry per direct pick. Only managed entries are
// replaced; every other provider, entry and key stays.
func emitModels(dir string, ps map[string]pick, apply bool, out *Result) error {
	path := filepath.Join(dir, modelsFile)
	cur, err := readJSON(path)
	if err != nil {
		return fmt.Errorf("read %s: %w", path, err)
	}
	root := cur.obj
	if root == nil {
		root = map[string]any{}
	}
	providers, err := objectAt(root, "providers", "providers")
	if err != nil {
		return err
	}
	if err := ensureProvider(providers, openrouterProvider, openrouterBase, openrouterKeyEnv); err != nil {
		return err
	}
	if err := ensureProvider(providers, darkbloomProvider, darkbloomBase, darkbloomKeyEnv); err != nil {
		return err
	}
	for _, slug := range preset.ManagedSlugs() {
		p, ok := ps[slug]
		if !ok {
			continue
		}
		if p.or.ok() {
			setEntry(providers, openrouterProvider, modelEntry(p, openrouterProvider))
		}
		if p.db.ok() {
			setEntry(providers, darkbloomProvider, modelEntry(p, darkbloomProvider))
		}
	}
	// Entries today's picks did not regenerate are never removed: an agent
	// override left on the previous choice still resolves.
	data, err := render(root)
	if err != nil {
		return fmt.Errorf("render %s: %w", modelsFile, err)
	}
	return write(path, cur.raw, data, apply, out)
}

// ensureProvider creates the provider block pi needs when absent; an
// existing block is never modified beyond its models list.
func ensureProvider(providers map[string]any, provider, base, keyEnv string) error {
	switch v := providers[provider].(type) {
	case nil:
		providers[provider] = map[string]any{"baseUrl": base, "api": completionsAPI, "apiKey": keyEnv}
	case map[string]any:
	default:
		return fmt.Errorf("providers.%s is not a JSON object (got %T)", provider, v)
	}
	return nil
}

// setEntry adds or replaces the entry with the same id in provider's models.
func setEntry(providers map[string]any, provider string, entry map[string]any) {
	prov, _ := providers[provider].(map[string]any) // ensureProvider created it
	models, _ := prov["models"].([]any)
	kept := models[:0:0]
	for _, m := range models {
		if em, ok := m.(map[string]any); ok && em["id"] == entry["id"] {
			continue
		}
		kept = append(kept, m)
	}
	prov["models"] = append(kept, entry)
}

// rolePrompt is the slot's preset system prompt: applied server-side by the
// OpenRouter preset, sent client-side on the Darkbloom route.
func rolePrompt(slug string) (string, bool) {
	system, _, ok := preset.Request(slug)
	return system, ok
}

// emitSettings merge-writes settings.json's subagents section: each builtin
// agent's agentOverrides entry gains (or replaces) its "model" field and,
// on the darkbloom route, its "systemPrompt", keeping every other key of the
// entry — thinking levels and the like — and every other settings key. It
// also pins subagents.defaultModel and subagents.defaultProvider to the
// worker's explicit choice, so agents and callers without an explicit model
// follow the same side. pi-subagents rejects unknown fields in override
// entries, so no marker is added here.
func emitSettings(dir string, ps map[string]pick, apply bool, out *Result) error {
	path := filepath.Join(dir, settingsFile)
	cur, err := readJSON(path)
	if err != nil {
		return fmt.Errorf("read %s: %w", path, err)
	}
	root := cur.obj
	if root == nil {
		root = map[string]any{}
	}
	subagents, err := objectAt(root, "subagents", "subagents")
	if err != nil {
		return err
	}
	overrides, err := objectAt(subagents, "agentOverrides", "subagents.agentOverrides")
	if err != nil {
		return err
	}
	for agent, slug := range agentFor {
		p, ok := ps[slug]
		if !ok {
			continue
		}
		entry, ok := overrides[agent].(map[string]any)
		if !ok {
			entry = map[string]any{}
			overrides[agent] = entry
		}
		entry["model"] = p.model
		prompt, hasPrompt := rolePrompt(slug)
		switch {
		case p.provider == darkbloomProvider:
			// Darkbloom has no presets: the client sends the role prompt.
			if !hasPrompt || prompt == "" {
				return fmt.Errorf("%s: no role prompt for darkbloom slot %s", settingsFile, slug)
			}
			entry["systemPrompt"] = prompt
		case hasPrompt && entry["systemPrompt"] == prompt:
			// This package wrote that prompt while the slot was routed to
			// darkbloom; the preset applies it server-side now. A different
			// (user) prompt is left alone.
			delete(entry, "systemPrompt")
		}
	}
	// The default follows the worker's slot through the same choice: an
	// agent or caller without an explicit model inherits today's side rather
	// than a hand-pinned one. defaultProvider mirrors the provider part so
	// bare model ids resolve onto the same side. With no worker pick the
	// keys are left exactly as the user set them.
	if p, ok := ps[agentFor["worker"]]; ok {
		subagents["defaultProvider"] = p.provider
		subagents["defaultModel"] = p.model
	}
	data, err := render(root)
	if err != nil {
		return fmt.Errorf("render %s: %w", settingsFile, err)
	}
	return write(path, cur.raw, data, apply, out)
}

// jsonFile is a parsed JSON object plus its raw bytes, for the unchanged
// check and to fail closed on an unparseable file rather than clobber it.
type jsonFile struct {
	obj map[string]any
	raw []byte
}

// readJSON reads and parses a JSON object file; a missing file yields a
// nil obj. Any other read or parse error is returned. The path is the
// caller-controlled agent-dir file this package owns.
func readJSON(path string) (jsonFile, error) {
	raw, err := os.ReadFile(path) //nolint:gosec // G304: path is the agent dir's models.json/settings.json
	if errors.Is(err, os.ErrNotExist) {
		return jsonFile{}, nil
	}
	if err != nil {
		return jsonFile{}, err
	}
	var obj map[string]any
	if err := json.Unmarshal(raw, &obj); err != nil {
		return jsonFile{}, fmt.Errorf("parse: %w", err)
	}
	return jsonFile{obj: obj, raw: raw}, nil
}

// objectAt returns root[key] as an object, creating it when absent and
// rejecting a non-object value under name.
func objectAt(root map[string]any, key, name string) (map[string]any, error) {
	switch v := root[key].(type) {
	case nil:
		obj := map[string]any{}
		root[key] = obj
		return obj, nil
	case map[string]any:
		return v, nil
	default:
		return nil, fmt.Errorf("%s is not a JSON object", name)
	}
}

// render is the on-disk form: two-space indented JSON with a trailing
// newline (map keys serialize sorted, so output is deterministic).
func render(root map[string]any) ([]byte, error) {
	b, err := json.MarshalIndent(root, "", "  ")
	if err != nil {
		return nil, err
	}
	return append(b, '\n'), nil
}

// write applies the rendered data atomically when it differs from the file
// on disk: temp file in the target directory, then rename, so a reader
// never sees a partial file and a failed write never destroys the old one.
func write(path string, cur, data []byte, apply bool, out *Result) error {
	name := filepath.Base(path)
	if cur != nil && bytes.Equal(cur, data) {
		return nil
	}
	out.Changed = append(out.Changed, name)
	if !apply {
		return nil
	}
	tmp, err := os.CreateTemp(filepath.Dir(path), ".pipresets-*")
	if err != nil {
		return fmt.Errorf("temp file for %s: %w", name, err)
	}
	tmpName := tmp.Name()
	cleanup := func() { _ = os.Remove(tmpName) }
	if err := writeFile(tmp, data); err != nil {
		cleanup()
		return fmt.Errorf("write %s: %w", name, err)
	}
	if err := os.Rename(tmpName, path); err != nil {
		cleanup()
		return fmt.Errorf("rename %s: %w", name, err)
	}
	return nil
}

// writeFile writes and closes the temp file at 0600: models.json may carry
// a literal apiKey the user stored, so both files stay owner-only.
func writeFile(f *os.File, data []byte) error {
	if _, err := f.Write(data); err != nil {
		_ = f.Close()
		return err
	}
	if err := f.Chmod(filePerm); err != nil {
		_ = f.Close()
		return err
	}
	return f.Close()
}
