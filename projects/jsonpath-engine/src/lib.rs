use serde_json::Value;
use std::fmt;

#[derive(Debug, Clone)]
pub struct Diagnostic { pub code: &'static str, pub message: String, pub offset: usize }
impl fmt::Display for Diagnostic { fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { write!(f, "{} at byte {}: {}", self.code, self.offset, self.message) } }
impl std::error::Error for Diagnostic {}
#[derive(Debug, Clone)] enum Step { Key(String), Index(usize), Wildcard, Filter(String, Cmp, Value) }
#[derive(Debug, Clone)] enum Cmp { Eq, Ne, Gt, Ge, Lt, Le }
#[derive(Debug, Clone)] pub struct Limits { pub max_steps: usize, pub max_depth: usize, pub max_results: usize, pub max_expression_bytes: usize }
impl Default for Limits { fn default() -> Self { Self { max_steps: 1_000_000, max_depth: 128, max_results: 10_000, max_expression_bytes: 4096 } } }
#[derive(Debug, Clone)] pub struct Query { steps: Vec<Step>, limits: Limits }

impl Query {
    pub fn compile(expr: &str, limits: Limits) -> Result<Self, Diagnostic> {
        if expr.len() > limits.max_expression_bytes { return Err(err("EXPRESSION_LIMIT", "expression exceeds configured byte limit", limits.max_expression_bytes)); }
        let b = expr.as_bytes(); let mut i = 0; let mut steps = Vec::new();
        if b.first() != Some(&b'$') { return Err(err("SYNTAX", "expression must start with '$'", 0)); } i += 1;
        while i < b.len() {
            if b[i] == b'.' {
                i += 1;
                if i < b.len() && b[i] == b'*' { steps.push(Step::Wildcard); i += 1; continue; }
                let start=i; while i<b.len() && (b[i].is_ascii_alphanumeric() || b[i]==b'_' || b[i]==b'-') { i+=1; }
                if start==i { return Err(err("SYNTAX", "expected property name", i)); }
                steps.push(Step::Key(expr[start..i].to_owned()));
            } else if b[i] == b'[' {
                let start=i; i+=1;
                if i<b.len() && (b[i]==b'\'' || b[i]==b'\"') {
                    let quote=b[i]; i+=1; let key=i; while i<b.len() && b[i]!=quote { i+=1; }
                    if i==b.len() { return Err(err("SYNTAX", "unterminated quoted property", start)); }
                    steps.push(Step::Key(expr[key..i].to_owned())); i+=1;
                    if i>=b.len() || b[i]!=b']' { return Err(err("SYNTAX", "expected closing bracket", i)); } i+=1;
                } else if i<b.len() && b[i]==b'*' { i+=1; if i>=b.len()||b[i]!=b']' { return Err(err("SYNTAX", "expected closing bracket", i)); } i+=1; steps.push(Step::Wildcard);
                } else if i+1<b.len() && b[i]==b'?' && b[i+1]==b'(' {
                    i+=2; let fs=i; while i<b.len() && b[i]!=b')' { i+=1; }
                    if i==b.len() { return Err(err("SYNTAX", "unterminated filter", start)); }
                    let raw=expr[fs..i].trim(); i+=1; if i>=b.len()||b[i]!=b']' { return Err(err("SYNTAX", "expected closing bracket", i)); } i+=1;
                    steps.push(parse_filter(raw, fs)?);
                } else {
                    let nstart=i; while i<b.len()&&b[i].is_ascii_digit(){i+=1;} if nstart==i{return Err(err("UNSUPPORTED", "only non-negative array indices are supported", start));}
                    let n=expr[nstart..i].parse().map_err(|_|err("SYNTAX","invalid array index",nstart))?;
                    if i>=b.len()||b[i]!=b']'{return Err(err("SYNTAX","expected closing bracket",i));}i+=1;steps.push(Step::Index(n));
                }
            } else { return Err(err("UNSUPPORTED", "unsupported JSONPath operator", i)); }
        }
        Ok(Self { steps, limits })
    }
    pub fn evaluate<'a>(&self, root: &'a Value) -> Result<Vec<&'a Value>, Diagnostic> {
        let mut current=vec![root]; let mut work=0usize;
        for step in &self.steps {
            let mut next=Vec::new();
            for v in current { work+=1; if work>self.limits.max_steps{return Err(err("TRAVERSAL_LIMIT","query traversal exceeded configured work",0));}
                match step {
                    Step::Key(k)=>if let Some(x)=v.get(k){next.push(x)}, Step::Index(n)=>if let Some(x)=v.get(*n){next.push(x)},
                    Step::Wildcard=>match v { Value::Array(a)=>next.extend(a.iter()), Value::Object(o)=>{let mut entries=o.iter().collect::<Vec<_>>();entries.sort_by(|a,b|a.0.cmp(b.0));next.extend(entries.into_iter().map(|(_,v)|v));}, _=>{} },
                    Step::Filter(k,op,want)=>if let Value::Array(a)=v { for item in a { work+=1; if work>self.limits.max_steps{return Err(err("TRAVERSAL_LIMIT","query traversal exceeded configured work",0));} if item.get(k).is_some_and(|got|compare(got,op,want)){next.push(item)} } }
                }
                if next.len()>self.limits.max_results{return Err(err("RESULT_LIMIT","query result count exceeded configured limit",0));}
            }
            current=next;
        }
        if self.steps.len()>self.limits.max_depth{return Err(err("DEPTH_LIMIT","query depth exceeded configured limit",0));}
        Ok(current)
    }
}
fn compare(a:&Value,op:&Cmp,b:&Value)->bool { let ord=match (a,b) { (Value::Number(x),Value::Number(y))=>x.as_f64().partial_cmp(&y.as_f64()).unwrap_or(std::cmp::Ordering::Equal), (Value::String(x),Value::String(y))=>x.cmp(y), _=>return match op {Cmp::Eq=>a==b,Cmp::Ne=>a!=b,_=>false} }; match op {Cmp::Eq=>ord.is_eq(),Cmp::Ne=>!ord.is_eq(),Cmp::Gt=>ord.is_gt(),Cmp::Ge=>!ord.is_lt(),Cmp::Lt=>ord.is_lt(),Cmp::Le=>!ord.is_gt()} }
fn parse_filter(s:&str,offset:usize)->Result<Step,Diagnostic>{let s=s.trim().strip_prefix('@').ok_or_else(||err("UNSUPPORTED","filter must begin with @",offset))?;let s=s.strip_prefix('.').ok_or_else(||err("UNSUPPORTED","filter requires a direct property",offset))?;let ops=[("==",Cmp::Eq),("!=",Cmp::Ne),(">=",Cmp::Ge),("<=",Cmp::Le),(">",Cmp::Gt),("<",Cmp::Lt)];for (sym,op) in ops {if let Some(p)=s.find(sym){let key=s[..p].trim();let raw=s[p+sym.len()..].trim();if key.is_empty(){break}let value=serde_json::from_str(raw).map_err(|_|err("UNSUPPORTED","filter literal must be JSON scalar",offset+p+sym.len()))?;if value.is_array()||value.is_object(){return Err(err("UNSUPPORTED","filter literal must be scalar",offset));}return Ok(Step::Filter(key.to_owned(),op,value));}}Err(err("UNSUPPORTED","unsupported filter expression",offset))}
fn err(code:&'static str,message:&str,offset:usize)->Diagnostic{Diagnostic{code,message:message.into(),offset}}

#[cfg(test)] mod tests { use super::*; #[test] fn nested_filter_and_order(){let v:Value=serde_json::from_str(r#"{"users":[{"n":"b","age":9},{"n":"a","age":20}]}"#).unwrap();let q=Query::compile("$.users[?(@.age >= 18)].n",Limits::default()).unwrap();assert_eq!(q.evaluate(&v).unwrap().iter().map(|x|x.as_str().unwrap()).collect::<Vec<_>>(),vec!["a"]);} #[test] fn rejects_and_bounds(){assert_eq!(Query::compile("$..x",Limits::default()).unwrap_err().code,"UNSUPPORTED");let v:Value=serde_json::from_str("[1,2,3]").unwrap();let q=Query::compile("$[*]",Limits{max_results:2,..Limits::default()}).unwrap();assert_eq!(q.evaluate(&v).unwrap_err().code,"RESULT_LIMIT");} }
