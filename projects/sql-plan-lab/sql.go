package planner

import (
	"fmt"
	"strings"
	"unicode"
)

type token string

func lex(s string) []token {
	out := []token{}
	for i := 0; i < len(s); {
		r := rune(s[i])
		if unicode.IsSpace(r) {
			i++
			continue
		}
		if s[i] == '\'' {
			j := i + 1
			for j < len(s) && s[j] != '\'' {
				j++
			}
			if j < len(s) {
				j++
			}
			out = append(out, token(s[i:j]))
			i = j
			continue
		}
		if strings.ContainsRune("(),;=", r) {
			out = append(out, token(string(r)))
			i++
			continue
		}
		if s[i] == '<' || s[i] == '>' || s[i] == '!' {
			j := i + 1
			if j < len(s) && s[j] == '=' {
				j++
			}
			out = append(out, token(s[i:j]))
			i = j
			continue
		}
		j := i
		for j < len(s) && !unicode.IsSpace(rune(s[j])) && !strings.ContainsRune("(),;=<>!", rune(s[j])) {
			j++
		}
		out = append(out, token(s[i:j]))
		i = j
	}
	return out
}

type parser struct {
	ts []token
	i  int
}

func (p *parser) take() string {
	if p.i >= len(p.ts) {
		return ""
	}
	v := string(p.ts[p.i])
	p.i++
	return v
}
func (p *parser) peek() string {
	if p.i >= len(p.ts) {
		return ""
	}
	return string(p.ts[p.i])
}
func (p *parser) accept(s string) bool {
	if strings.EqualFold(p.peek(), s) {
		p.i++
		return true
	}
	return false
}
func parseSQL(sql string) (Query, error) {
	p := parser{ts: lex(sql)}
	q := Query{Filters: map[string][]Predicate{}}
	if !p.accept("select") {
		return q, fmt.Errorf("expected SELECT")
	}
	for {
		v := p.take()
		if v == "" {
			return q, fmt.Errorf("expected projection")
		}
		q.Projection = append(q.Projection, v)
		if !p.accept(",") {
			break
		}
	}
	if !p.accept("from") {
		return q, fmt.Errorf("expected FROM")
	}
	first := strings.ToLower(p.take())
	if first == "" {
		return q, fmt.Errorf("expected table")
	}
	q.Tables = append(q.Tables, first)
	for p.accept("join") {
		t := strings.ToLower(p.take())
		if t == "" {
			return q, fmt.Errorf("expected joined table")
		}
		q.Tables = append(q.Tables, t)
		if !p.accept("on") {
			return q, fmt.Errorf("expected ON")
		}
		l := p.take()
		if !p.accept("=") {
			return q, fmt.Errorf("joins must use equality")
		}
		r := p.take()
		a := strings.Split(l, ".")
		b := strings.Split(r, ".")
		if len(a) != 2 || len(b) != 2 {
			return q, fmt.Errorf("join columns must be qualified")
		}
		q.Joins = append(q.Joins, Join{strings.ToLower(a[0]), strings.ToLower(b[0]), strings.ToLower(a[1]), strings.ToLower(b[1])})
	}
	if p.accept("where") {
		for {
			left := p.take()
			op := p.take()
			value := p.take()
			if left == "" || op == "" || value == "" {
				return q, fmt.Errorf("incomplete WHERE predicate")
			}
			parts := strings.Split(left, ".")
			table, col := first, strings.ToLower(parts[len(parts)-1])
			if len(parts) == 2 {
				table = strings.ToLower(parts[0])
			}
			if len(parts) > 2 {
				return q, fmt.Errorf("invalid column reference %s", left)
			}
			if !strings.Contains(" = < > <= >= != ", " "+op+" ") {
				return q, fmt.Errorf("unsupported operator %s", op)
			}
			q.Filters[table] = append(q.Filters[table], Predicate{col, op, value})
			if !p.accept("and") {
				break
			}
		}
	}
	p.accept(";")
	if p.peek() != "" {
		return q, fmt.Errorf("unexpected token %q", p.peek())
	}
	return q, nil
}
