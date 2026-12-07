// 설계 원본(model.json)에서 설계 문서 5종의 내용을 뽑는다.
// 검토 화면(브라우저)이 문서 보기를 그릴 때 쓴다. 문서 내보내기는 같은 일을 하는 Rust 쪽(crates/core/src/design/docs.rs)이 맡는다.
// 두 쪽은 같은 결과를 내야 한다. 한쪽을 고치면 다른 쪽도 고친다.
// 화면 그리기나 파일 쓰기는 하지 않는다. 받은 원본만 읽어 표 모양의 자료를 돌려준다.
//
// 돌려주는 모양:
//   [{ id, no, title, intro, sections: [{ id, title, note, columns, rows: [{ target, cells, internal }] }] }]
//   target 은 코멘트 대상({ type, id, label, context, screen, state })이고, 검토 화면에서 그 행에 코멘트를 달 때 쓴다.
//   cells 는 columns 와 같은 순서의 글이다(여러 값은 ' · '로 잇는다).
//   no 는 설계 문서 10종 안에서의 번호다. 01·06·07·09·10 은 글로 쓰는 문서이고 prose-model.js 가 읽는다.
//   11 요구사항 추적표(buildTrace)는 위 문서들의 연결을 다시 모아 보이는 표다. 따로 써서 맞추지 않는다.

import { clipUnits } from './prose-model.js';

const join = (values) => [...new Set(values.filter(Boolean))].join(' · ');
const byId = (list) => new Map((list ?? []).map((item) => [item.id, item]));

/** 기능이 쓰이는 화면과, 동작 조건이 쓰이는 곳(화면 항목, 호출 흐름)을 번호 기준으로 모은다. */
const collectUses = (model) => {
  const screensByFunction = new Map();
  const usesByRule = new Map();
  const push = (map, key, value) => map.set(key, [...(map.get(key) ?? []), value]);
  for (const screen of model.screens ?? []) {
    for (const element of screen.elements ?? []) {
      if (element.function) push(screensByFunction, element.function, screen.id);
      for (const rule of element.rules ?? []) push(usesByRule, rule, element.id);
    }
  }
  // 화면 없이 도는 동작(주기 실행 등)에만 걸린 조건도 쓰이는 곳이 보이게 호출 흐름 번호를 함께 적는다.
  for (const action of model.actions ?? []) for (const step of action.steps ?? []) for (const rule of step.rules ?? []) push(usesByRule, rule, action.id);
  return { screensByFunction, usesByRule };
};

/**
 * @param {object} model  설계 원본. 회의용 보기에서는 internal 키가 이미 빠져 있다
 * @returns {Array<object>} 문서 목록
 */
export function buildDocs(model) {
  const requirements = model.requirements ?? [];
  const functions = model.functions ?? [];
  const rules = model.rules ?? [];
  const interfaces = model.interfaces ?? [];
  const actions = model.actions ?? [];
  const screens = model.screens ?? [];
  const apps = byId(model.apps);
  const fn = byId(functions);
  const { screensByFunction, usesByRule } = collectUses(model);
  const target = (type, id, label, context, screen = '') => ({ type, id, label, context, screen, state: '' });
  const note = (item) => item?.internal?.note ?? '';

  const functionsByRequirement = new Map();
  for (const f of functions) for (const r of f.requirements ?? []) functionsByRequirement.set(r, [...(functionsByRequirement.get(r) ?? []), f.id]);
  const interfacesByFunction = new Map();
  for (const i of interfaces) if (i.function) interfacesByFunction.set(i.function, [...(interfacesByFunction.get(i.function) ?? []), i.id]);
  const accessByInterface = new Map();
  for (const a of actions) if (a.interface && a.access) accessByInterface.set(a.interface, [...(accessByInterface.get(a.interface) ?? []), a.access]);

  const docs = [];

  // 1. 요구사항 정의서
  docs.push({
    id: 'requirements',
    no: '02',
    title: '요구사항 정의서',
    intro: '계약과 협의에서 나온 요구사항과, 각 요구사항을 구현하는 기능의 연결.',
    sections: [
      {
        id: 'requirements',
        title: '요구사항',
        note: '',
        columns: ['번호', '요구사항', '근거', '구현하는 기능'],
        rows: requirements.map((r) => ({
          target: target('requirement', r.id, r.text, '요구사항 정의서'),
          cells: [r.id, r.text, r.source ?? '', join((functionsByRequirement.get(r.id) ?? []).map((id) => `${id} ${fn.get(id)?.name ?? ''}`))],
          internal: note(r),
        })),
      },
    ],
  });

  // 2. 기능 정의서(기능 + 동작 조건)
  docs.push({
    id: 'functions',
    no: '03',
    title: '기능 정의서',
    intro: '기능과 그 기능이 쓰이는 화면·인터페이스, 그리고 기능이 따르는 동작 조건. 동작 조건의 구분이 기본안인 것은 확인이 필요한 값.',
    sections: [
      {
        id: 'functions',
        title: '기능',
        note: '',
        columns: ['번호', '기능', '사용자', '요구사항', '화면', '인터페이스'],
        rows: functions.map((f) => ({
          target: target('function', f.id, f.name, '기능 정의서'),
          cells: [f.id, f.name, f.actor ?? '', join(f.requirements ?? []), join(screensByFunction.get(f.id) ?? []), join(interfacesByFunction.get(f.id) ?? [])],
          internal: note(f),
        })),
      },
      {
        id: 'rules',
        title: '동작 조건',
        note: '구분: 계약(계약서에 있는 것) · 기본안(먼저 제안한 값, 확인 필요) · 설계 기준(구현 방식으로 정한 것)',
        columns: ['번호', '조건', '내용', '구분', '확인할 것', '쓰이는 곳'],
        rows: rules.map((r) => ({
          target: target('rule', r.id, r.name, '기능 정의서 · 동작 조건'),
          cells: [r.id, r.name, r.text, r.status ?? '', r.ask ?? '', join(usesByRule.get(r.id) ?? [])],
          internal: note(r),
        })),
      },
    ],
  });

  // 3. 프로세스 정의서
  docs.push({
    id: 'processes',
    no: '04',
    title: '프로세스 정의서',
    intro: '업무 흐름을 단계로 나누고, 단계마다 누가 어느 화면에서 어떤 기능을 쓰는지 적음.',
    sections: (model.processes ?? []).map((p) => ({
      id: p.id,
      title: `${p.id} ${p.name}`,
      note: '',
      columns: ['번호', '수행 주체', '내용', '화면', '기능'],
      rows: p.steps.map((st) => ({
        target: target('step', st.id, st.text, `${p.id} ${p.name}`, st.screen ?? ''),
        cells: [st.id, st.actor ?? '', st.branch ? `${st.text} (${st.branch})` : st.text, st.screen ?? '', join(st.functions ?? [])],
        internal: note(st),
      })),
    })),
  });

  // 4. 화면 정의서
  const planned = model.planned ?? [];
  docs.push({
    id: 'screens',
    no: '05',
    title: '화면 정의서',
    intro: '화면마다 목적과 상태, 화면 항목의 동작을 적음. 화면 항목 번호는 화면 시연본의 표식과 같음.',
    sections: [
      ...screens.map((sc) => ({
        id: sc.id,
        title: `${sc.id} ${sc.title}`,
        screen: sc.id,
        note: join([apps.get(sc.app)?.label, sc.desc, `상태: ${(sc.states ?? []).map((s) => s.label).join(', ')}`]),
        columns: ['번호', '항목', '종류', '설명', '기능', '동작 조건', '호출'],
        rows: (sc.elements ?? []).map((el) => ({
          target: target('element', el.id, el.label, `${sc.id} ${sc.title}`, sc.id),
          cells: [el.id, el.label, el.type ?? '', el.desc ?? '', el.function ?? '', join(el.rules ?? []), el.action ?? ''],
          internal: note(el),
        })),
      })),
      ...(planned.length
        ? [
            {
              id: 'planned',
              title: '아직 그리지 않은 화면',
              note: '예정: 만들 화면 · 보류: 필요한지 협의할 화면',
              columns: ['번호', '화면', '설명', '상태', '협의할 것'],
              rows: planned.map((sc) => ({
                target: target('screen', sc.id, sc.title, `화면 목록 · ${sc.status}`),
                cells: [sc.id, sc.title, sc.desc ?? '', sc.status ?? '', sc.ask ?? ''],
                internal: note(sc),
              })),
            },
          ]
        : []),
    ],
  });

  // 5. 인터페이스 정의서
  docs.push({
    id: 'interfaces',
    no: '08',
    title: '인터페이스 정의서',
    intro: '화면이 서버를 부르는 인터페이스와, 누가 무엇에 대해 부를 수 있는지.',
    sections: [
      {
        id: 'interfaces',
        title: '인터페이스',
        note: '',
        columns: ['번호', '이름', '방식', '경로', '서비스', '기능', '호출 권한'],
        rows: interfaces.map((i) => ({
          target: target('interface', i.id, i.name, '인터페이스 정의서'),
          cells: [i.id, i.name, i.method ?? '', i.path ?? '', i.service ?? '', i.function ?? '', join(accessByInterface.get(i.id) ?? [])],
          internal: note(i),
        })),
      },
    ],
  });

  return docs;
}

/**
 * 원본에서 뽑은 문서에 같은 번호의 글(design/docs/NN-이름.md)이 있으면 한 문서로 합친다.
 * 글의 '@표 <이름>' 자리에 그 이름의 뽑은 표가 들어가고, '@표 *' 자리에는 아직 놓이지 않은 표가 절 제목과 함께 차례로 들어간다.
 * 합친 문서는 글 문서의 모양(prose)이고, 표의 행은 원래의 코멘트 대상(요구사항, 화면 항목 등)을 그대로 가진다.
 * @param {Array<object>} modelDocs  buildDocs 의 결과
 * @param {Array<object>} proseDocs  parseProse 로 읽은 글 문서들
 * @returns {Array<object>} 번호 순의 문서. 합친 문서에는 hybrid 와 proseId(글 쪽 번호 앞머리)가 붙는다
 */
export function composeDocs(modelDocs, proseDocs) {
  const proseByNo = new Map(proseDocs.map((d) => [d.no, d]));
  const modelNos = new Set(modelDocs.map((d) => d.no));
  const merged = modelDocs.map((doc) => (proseByNo.has(doc.no) ? fillSlots(doc, proseByNo.get(doc.no)) : doc));
  return [...merged, ...proseDocs.filter((d) => !modelNos.has(d.no))].sort((x, y) => x.no.localeCompare(y.no));
}
function fillSlots(modelDoc, proseDoc) {
  const left = new Map(modelDoc.sections.map((sec) => [sec.id, sec]));
  const problems = [...(proseDoc.problems ?? [])];
  const docLabel = `${proseDoc.no} ${proseDoc.title}`;
  const sectionTarget = (id, label) => ({ type: 'section', id, label, context: docLabel, screen: '', state: '' });
  // 뽑은 절 하나가 차지하는 블록: 절의 설명(있으면)과 표
  const blocksOf = (gs) => {
    // 대상 이름은 앞 60단위(Rust 쪽 docs.rs 와 같은 셈). 이모지를 반으로 자르지 않는다(clipUnits)
    const note = gs.note ? [{ kind: 'p', target: sectionTarget(`${proseDoc.id}-${gs.id}-note`, clipUnits(gs.note, 60)), text: gs.note }] : [];
    return [...note, { kind: 'table', columns: gs.columns, rows: gs.rows, generated: gs.id, plain: Boolean(gs.plain) }];
  };
  const rowsOf = (gs, blocks) => [...blocks.filter((b) => b.kind === 'p').map((b) => ({ target: b.target })), ...gs.rows.map((r) => ({ target: r.target }))];
  const sections = [];
  for (const section of proseDoc.sections) {
    const blocks = [];
    const rows = [...section.rows];
    const tail = [];
    for (const block of section.blocks) {
      if (block.kind !== 'slot') {
        blocks.push(block);
        continue;
      }
      if (block.ref === '*') {
        for (const gs of [...left.values()]) {
          left.delete(gs.id);
          const target = sectionTarget(`${proseDoc.id}-${gs.id}`, gs.title);
          const own = blocksOf(gs);
          tail.push({ id: target.id, number: gs.id, level: 3, title: gs.title, target, gen: gs.id, screen: gs.screen ?? '', blocks: own, rows: [{ target }, ...rowsOf(gs, own)] });
        }
        continue;
      }
      const gs = left.get(block.ref);
      if (!gs) {
        problems.push(`@표 ${block.ref}: 뽑은 표에 없는 이름이거나 두 번 놓았음`);
        continue;
      }
      left.delete(gs.id);
      const own = blocksOf(gs);
      blocks.push(...own);
      rows.push(...rowsOf(gs, own));
    }
    sections.push({ ...section, blocks, rows }, ...tail);
  }
  if (left.size) problems.push(`놓이지 않은 표: ${[...left.keys()].join(', ')} ('@표 이름' 또는 '@표 *'를 적어야 함)`);
  if (proseDoc.title !== modelDoc.title) problems.push(`문서 제목이 원본에서 뽑는 문서의 이름(${modelDoc.title})과 다름`);
  return { ...proseDoc, id: modelDoc.id, proseId: proseDoc.id, hybrid: true, sections, problems };
}

/** 글 문서 끝에 두는 계약 대응 표의 절 제목. 요구사항 추적표가 이 절의 표를 모은다. */
export const CONTRACT_MAP = /계약 요건과의 대응/;

/**
 * 요구사항 추적표: 계약의 요구사항이 설계의 어디에 반영되었는지를 한 문서로 모은다.
 *   1) 기능 요구사항: 요구사항 → 기능 → 그 기능이 놓인 프로세스·화면·인터페이스 → 확인하는 시험
 *   2) 기술·품질 요건: 글 문서 끝의 '계약 요건과의 대응' 표를 문서 순으로 모은 것
 * 행의 코멘트 대상은 원래 항목(요구사항, 글 문서의 표 행)이다. 여기서 단 코멘트가 원래 문서에도 보인다.
 * @param {object} model  설계 원본
 * @param {Array<object>} [proseDocs]  parseProse 로 읽은 글 문서들
 * @returns {object} 문서. derived 는 다른 문서의 항목을 다시 보이는 문서라는 표시다(읽기용 HTML 이 번호의 정의 위치로 삼지 않는다)
 */
export function buildTrace(model, proseDocs = []) {
  const functions = model.functions ?? [];
  const fn = byId(functions);
  const { screensByFunction } = collectUses(model);
  const push = (map, key, value) => map.set(key, [...(map.get(key) ?? []), value]);
  const functionsByRequirement = new Map();
  for (const f of functions) for (const r of f.requirements ?? []) push(functionsByRequirement, r, f.id);
  const interfacesByFunction = new Map();
  for (const i of model.interfaces ?? []) if (i.function) push(interfacesByFunction, i.function, i.id);
  const processesByFunction = new Map();
  for (const p of model.processes ?? []) for (const st of p.steps ?? []) for (const f of st.functions ?? []) push(processesByFunction, f, p.id);
  const across = (ids, map) => join(ids.flatMap((id) => map.get(id) ?? []));

  const functional = {
    id: 'trace-functions',
    title: '기능 요구사항',
    note: '요구사항마다 구현하는 기능과 그 기능이 놓인 프로세스, 화면, 인터페이스. 시험 칸은 시험 계획서의 통합 시험(프로세스 단위), 호환성 시험(화면 흐름), 권한 시험(인터페이스 단위) 가운데 해당하는 것',
    columns: ['번호', '요구사항', '근거', '기능', '프로세스', '화면', '인터페이스', '시험'],
    rows: (model.requirements ?? []).map((r) => {
      const ids = functionsByRequirement.get(r.id) ?? [];
      const processes = across(ids, processesByFunction);
      const screens = across(ids, screensByFunction);
      const interfaces = across(ids, interfacesByFunction);
      return {
        target: { type: 'requirement', id: r.id, label: r.text, context: '요구사항 추적표', screen: '', state: '' },
        cells: [r.id, r.text, r.source ?? '', join(ids.map((id) => `${id} ${fn.get(id)?.name ?? ''}`)), processes, screens, interfaces, join([processes && '통합', screens && '호환성', interfaces && '권한'])],
        internal: r.internal?.note ?? '',
      };
    }),
  };
  const technical = {
    id: 'trace-contract',
    title: '기술·품질 요건',
    plain: true,
    note: '계약서의 기술 구성, 구현·검증 조건, 설계 원칙이 어느 설계 문서의 어디에 적혀 있는지. 각 문서 끝의 계약 요건과의 대응 표를 문서 순으로 모은 것',
    columns: ['계약 요건', '설계 문서', '위치'],
    rows: [...proseDocs]
      .sort((a, b) => a.no.localeCompare(b.no))
      .flatMap((doc) =>
        doc.sections
          .filter((s) => CONTRACT_MAP.test(s.title))
          .flatMap((s) => s.blocks.filter((b) => b.kind === 'table'))
          .flatMap((table) => table.rows.map((row) => ({ target: row.target, cells: [row.cells[0] ?? '', `${doc.no} ${doc.title}`, row.cells[1] ?? ''], internal: '' }))),
      ),
  };
  return {
    id: 'trace',
    no: '11',
    title: '요구사항 추적표',
    derived: true,
    intro: '계약의 요구사항이 설계 문서의 어디에 반영되었는지를 모은 표. 요구사항 정의서부터 인터페이스 정의서까지의 연결과 각 설계 문서의 계약 대응 표에서 뽑으며, 확정 기준은 각 설계 문서임.',
    sections: [functional, technical],
  };
}

/** 코멘트 대상 종류가 어느 문서에 속하는지(화면 항목은 화면 시연 쪽에서 본다). */
export const DOC_OF_TARGET = { requirement: 'requirements', function: 'functions', rule: 'functions', step: 'processes', interface: 'interfaces' };

/**
 * 문서 하나를 Markdown 으로 바꾼다(내보내기 도구용).
 * @param {object} doc  buildDocs 의 한 항목
 * @param {{ internal?: boolean }} [options]  internal 이면 내부 메모 열을 붙인다
 * @returns {string}
 */
export function docToMarkdown(doc, { internal = false } = {}) {
  const lines = [`# ${doc.title}`, '', doc.intro, ''];
  for (const section of doc.sections) lines.push(`## ${section.title}`, '', ...sectionMarkdown(section, { internal }), '');
  return `${lines.join('\n').trimEnd()}\n`;
}
/** 뽑은 절 하나의 설명과 표를 Markdown 줄로 바꾼다. */
function sectionMarkdown(section, { internal = false } = {}) {
  const cell = (text) => String(text ?? '').replaceAll('|', '\\|').replace(/\s*\n\s*/g, ' ');
  const lines = [];
  if (section.note) lines.push(section.note, '');
  const withNote = internal && section.rows.some((row) => row.internal);
  const columns = withNote ? [...section.columns, '내부 메모'] : section.columns;
  lines.push(`| ${columns.join(' | ')} |`, `|${columns.map(() => '---').join('|')}|`);
  for (const row of section.rows) lines.push(`| ${[...row.cells, ...(withNote ? [row.internal] : [])].map(cell).join(' | ')} |`);
  return lines;
}
/**
 * 글에 '@표' 자리가 있는 문서를 Markdown 으로 바꾼다(내보내기 도구용). 자리마다 뽑은 표를 넣는다.
 * @param {string} text  글 문서의 글(내부 메모를 뺐으면 뺀 글)
 * @param {object} modelDoc  buildDocs 의 한 항목
 * @param {{ internal?: boolean }} [options]
 * @returns {string}
 */
export function hybridToMarkdown(text, modelDoc, { internal = false } = {}) {
  const left = new Map(modelDoc.sections.map((sec) => [sec.id, sec]));
  const out = [];
  for (const line of text.split('\n')) {
    const slot = /^@표\s+(\S+)\s*$/.exec(line.trim());
    if (!slot) {
      out.push(line);
      continue;
    }
    const picked = slot[1] === '*' ? [...left.values()] : left.has(slot[1]) ? [left.get(slot[1])] : [];
    for (const section of picked) {
      left.delete(section.id);
      if (slot[1] === '*') out.push(`### ${section.title}`, '');
      out.push(...sectionMarkdown(section, { internal }), '');
    }
  }
  return `${out.join('\n').replace(/\n{3,}/g, '\n\n').trimEnd()}\n`;
}
