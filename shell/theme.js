// 첫 화면부터 브라우저의 저장값 또는 데스크톱 앱이 지정한 테마를 쓴다.
const root = document.documentElement;
const button = document.getElementById('btn-theme');
const params = new URLSearchParams(location.search);
const embedded = params.has('embed');
const storageKey = 'feedev-theme';
const system = matchMedia('(prefers-color-scheme: dark)');
const reducedMotion = matchMedia('(prefers-reduced-motion: reduce)');
let preference = embedded ? params.get('theme') : null;
if (!embedded) {
  try {
    preference = localStorage.getItem(storageKey);
  } catch {
    // 브라우저가 저장소를 막아도 이 창에서는 바꿀 수 있다.
  }
}
const prefersDark = () => (['dark', 'light'].includes(preference) ? preference === 'dark' : system.matches);

// 끼워 넣기에서는 앱이 창 전체를 한 번에 전환한다. 앱의 테마를 브라우저에 저장하지 않는다.
export const applyTheme = (dark) => {
  if (typeof dark !== 'boolean') return;
  const theme = dark ? 'dark' : 'light';
  if (root.dataset.theme === theme) return;
  // 매트릭스 모드의 색상 보간이 원형 전환 안쪽의 새 화면에 겹치지 않게 한다.
  root.classList.add('changing-theme');
  root.dataset.theme = theme;
  button.setAttribute('aria-pressed', String(dark));
  button.title = dark ? '라이트 모드로 전환' : '다크 모드로 전환';
  void root.offsetWidth;
  root.classList.remove('changing-theme');
};

let reveal;
const toggleTheme = () => {
  const dark = !prefersDark();
  preference = dark ? 'dark' : 'light';
  try {
    localStorage.setItem(storageKey, preference);
  } catch {
    // 저장하지 못해도 전환은 계속한다.
  }
  reveal?.skipTransition();
  if (!document.startViewTransition || reducedMotion.matches) return applyTheme(dark);

  // 단추가 두 번째 줄로 내려가거나 키보드로 누른 때도 단추 한가운데에서 시작한다.
  const box = button.getBoundingClientRect();
  const x = box.left + box.width / 2;
  const y = box.top + box.height / 2;
  const radius = Math.hypot(Math.max(x, innerWidth - x), Math.max(y, innerHeight - y));
  root.style.setProperty('--theme-origin', `${x}px ${y}px`);
  root.style.setProperty('--theme-radius', `${Math.ceil(radius)}px`);
  // 빠르게 다시 눌렀으면 앞 전환의 늦은 콜백도 마지막 선택을 따른다.
  try {
    reveal = document.startViewTransition(() => applyTheme(prefersDark()));
  } catch {
    return applyTheme(dark);
  }
  const transition = reveal;
  transition.ready.catch(() => {}); // 다른 전환으로 건너뛰어도 위 콜백은 실행된다.
  transition.finished.then(() => {
    if (reveal === transition) reveal = null;
  });
};

root.classList.toggle('embed', embedded);
applyTheme(prefersDark());
if (!embedded) {
  button.addEventListener('click', toggleTheme);
  system.addEventListener('change', () => applyTheme(prefersDark()));
  window.addEventListener('storage', (event) => {
    if (event.key !== storageKey && event.key !== null) return;
    preference = event.newValue;
    reveal?.skipTransition();
    applyTheme(prefersDark());
  });
}
