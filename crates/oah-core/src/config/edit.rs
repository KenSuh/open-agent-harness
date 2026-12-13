// 설정 변경 요청을 표현한다. 저장과 도구 설정 계획이 같은 키 경로·값 형식을 쓴다.
use super::value::Value;

/// One change a caller asks for.
#[derive(Debug, Clone, PartialEq)]
pub enum Edit {
    /// Sets the value at a key path, such as `["stages", "plan"]`.
    Set { path: Vec<String>, value: Value },
    /// Removes the key at a path, if present.
    Remove { path: Vec<String> },
}

impl Edit {
    pub fn set<S: AsRef<str>>(path: &[S], value: impl Into<Value>) -> Edit {
        Edit::Set {
            path: path.iter().map(|part| part.as_ref().to_string()).collect(),
            value: value.into(),
        }
    }

    pub fn remove<S: AsRef<str>>(path: &[S]) -> Edit {
        Edit::Remove {
            path: path.iter().map(|part| part.as_ref().to_string()).collect(),
        }
    }
}
