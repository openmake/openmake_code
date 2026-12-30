//! 대화 창의 화면 없는 부분 — [`blocks`] 답의 글을 조각으로 나누고, [`called`] 부를 수 있는 이름을 값으로, [`compare`]·[`changes`] 바뀐 파일의 비교와 되돌린 결과를 값으로 바꾸고, [`work`] 도구가 한 일의 내용을 쥐고, [`model`] 대화의 상태와 조각을 쥔다.

pub mod blocks;
pub mod called;
pub mod changes;
pub mod compare;
pub mod model;
pub mod tools;
pub mod work;
