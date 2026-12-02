package replay

import (
	"net/http"
	"regexp"
	"strings"
)

// Redaction records a privacy transformation applied before an interaction is persisted.
type Redaction struct {
	Kind    string `json:"kind"`
	Name    string `json:"name"`
	Matches int    `json:"matches"`
}

// RedactionRule masks a complete header when Header is set, or replaces every
// match in the body when Pattern is set. Replacement defaults to [REDACTED].
type RedactionRule struct {
	Header      string `json:"header,omitempty"`
	Pattern     string `json:"pattern,omitempty"`
	Replacement string `json:"replacement,omitempty"`
}

// Redact applies configured header and body rules. Invalid body expressions are
// ignored by this convenience function; use CompileRedactionRules to validate
// rules when loading configuration.
func Redact(headers http.Header, body []byte, rules []RedactionRule) (http.Header, []byte, []Redaction) {
	compiled, _ := CompileRedactionRules(rules)
	return redactCompiled(headers, body, rules, compiled)
}

// CompileRedactionRules validates and compiles all body patterns.
func CompileRedactionRules(rules []RedactionRule) ([]*regexp.Regexp, error) {
	out := make([]*regexp.Regexp, len(rules))
	for i, rule := range rules {
		if strings.TrimSpace(rule.Pattern) == "" {
			continue
		}
		re, err := regexp.Compile(rule.Pattern)
		if err != nil {
			return nil, err
		}
		out[i] = re
	}
	return out, nil
}

// RedactWithCompiled applies rules previously validated by CompileRedactionRules.
func RedactWithCompiled(headers http.Header, body []byte, rules []RedactionRule, compiled []*regexp.Regexp) (http.Header, []byte, []Redaction) {
	return redactCompiled(headers, body, rules, compiled)
}

func redactCompiled(headers http.Header, body []byte, rules []RedactionRule, compiled []*regexp.Regexp) (http.Header, []byte, []Redaction) {
	outHeaders := headers.Clone()
	outBody := append([]byte(nil), body...)
	var records []Redaction
	for i, rule := range rules {
		if rule.Header != "" {
			name := http.CanonicalHeaderKey(strings.TrimSpace(rule.Header))
			count := 0
			for existing, vals := range outHeaders {
				if strings.EqualFold(existing, name) {
					count += len(vals)
					delete(outHeaders, existing)
				}
			}
			if count > 0 {
				records = append(records, Redaction{Kind: "header", Name: strings.ToLower(name), Matches: count})
			}
		}
		if i < len(compiled) && compiled[i] != nil {
			re := compiled[i]
			count := len(re.FindAllIndex(outBody, -1))
			if count != 0 {
				replacement := rule.Replacement
				if replacement == "" {
					replacement = "[REDACTED]"
				}
				outBody = re.ReplaceAll(outBody, []byte(replacement))
				records = append(records, Redaction{Kind: "body", Name: rule.Pattern, Matches: count})
			}
		}
	}
	return outHeaders, outBody, records
}
