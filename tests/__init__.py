# 테스트 패키지 초기화 — 문서·개인정보 검사 테스트가 외부 네트워크에 닿지 않게 막는다.
from tests.helpers import block_network

block_network()
