//! 작업 폴더를 보는 명령 셋. 열린 대화의 손잡이로 읽어, 질문이 도는 동안에도 답한다.

use super::Handle;
use crate::files::{Page, Paths, Tree};

impl Handle {
    /// 폴더 하나의 이름. `folder` 가 비면 작업 폴더다.
    pub async fn files_list(&self, folder: String) -> Option<Tree> {
        self.read(Tree::refused, move |look| Tree::read(look, folder))
            .await
    }

    /// 파일의 글을 `from` 줄(1부터)부터.
    pub async fn files_read(&self, path: String, from: usize) -> Option<Page> {
        self.read(Page::refused, move |look| Page::read(look, path, from))
            .await
    }

    /// 작업 폴더의 파일 이름 모두.
    pub async fn files_find(&self) -> Option<Paths> {
        self.read(Paths::refused, Paths::read).await
    }
}
