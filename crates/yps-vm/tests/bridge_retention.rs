//! Measure bridge retention with:
//! `cargo test -p yps-vm --test bridge_retention -- --ignored --nocapture`

use yps_lexer::{Lexer, SourceFile};
use yps_parser::Parser;
use yps_vm::{Vm, compile_program};

#[test]
#[ignore = "diagnostic: reports VM allocations after cycle collection"]
fn measure_bridge_retention() {
    for (kind, factory, evaluate) in [
        ("callback", "йопта создать(н) { гыы данные = [н + 1, н + 2]; отвечаю () => данные[0]; }", "экземпляр()"),
        (
            "generator",
            "пиздюли создать(н) { гыы данные = [н + 1, н + 2]; поебалу данные[0]; поебалу данные[1]; }",
            "экземпляр.следующий().значение",
        ),
    ] {
        for size in [1000, 4000, 16000] {
            let expected = size * (size + 1) / 2;
            let [control, crossing] = ["ноль", "экземпляр"].map(|stored| {
                count_after_gc(format!(
                    r#"{factory}
                    гыы м = Карта();
                    гыы сумма = 0;
                    го (гыы и = 0; и < {size}; и++) {{
                        гыы экземпляр = создать(и);
                        сумма += {evaluate};
                        м.поставить(0, {stored});
                        м.удалить(0);
                    }}
                    вилкойвглаз (сумма !== {expected} || м.размер !== 0) {{
                        кидай "неверный результат измерения";
                    }}"#
                ))
            });
            println!("{kind:9} {size:5} iterations: {control:5} control, {crossing:5} crossing");
        }
    }
}

#[test]
fn deleted_map_callbacks_do_not_retain_captured_objects() {
    let [control, direct, nested] = ["ноль", "колбэк", "{вызвать: колбэк}"].map(|stored| {
        count_after_gc(format!(
            r#"
            йопта создать(н) {{
                гыы данные = {{вложено: [н]}};
                данные.себя = данные;
                отвечаю () => данные.вложено[0];
            }}
            гыы м = Карта();
            го (гыы и = 0; и < 1000; и++) {{
                гыы колбэк = создать(и);
                м.поставить(0, {stored});
                м.удалить(0);
            }}
            вилкойвглаз (м.размер !== 0) {{ кидай "карта не пуста"; }}
            "#
        ))
    });
    assert_eq!([direct, nested], [control, control], "deleted callbacks, direct or nested, must not retain captures");
}

#[test]
fn map_keeps_callbacks_callable_and_preserves_identity_across_gc() {
    std::thread::spawn(|| {
        let mut vm = Vm::new();
        run(
            &mut vm,
            r#"
            гыы м = Карта();
            йопта сохранить(номер) {
                гыы данные = {вложено: [номер]};
                гыы колбэк = () => данные.вложено[0] + 1;
                вилкойвглаз (номер === 41) {
                    м.поставить("прямой", колбэк);
                    м.поставить(колбэк, "тот же");
                } иливжопураз {
                    м.поставить("вложенный", {вызвать: колбэк});
                }
            }
            сохранить(41);
            сохранить(99);
            "#,
        );
        vm.collect_cycles();
        run(
            &mut vm,
            r#"
            гыы колбэк = м.get("прямой");
            вилкойвглаз (колбэк !== м.get("прямой") || м.get(колбэк) !== "тот же") {
                кидай "изменилась идентичность колбэка";
            }
            вилкойвглаз (колбэк() !== 42) { кидай "потеряно захваченное значение"; }
            гыы вложенный = м.get("вложенный").вызвать;
            вилкойвглаз (вложенный !== м.get("вложенный").вызвать || вложенный() !== 100) {
                кидай "потерян вложенный колбэк";
            }
            "#,
        );
    })
    .join()
    .unwrap();
}

fn count_after_gc(src: String) -> usize {
    // The bridge's caches are thread-local, so each sample needs a fresh thread.
    std::thread::spawn(move || {
        let mut vm = Vm::new();
        run(&mut vm, &src);
        vm.collect_cycles();
        vm.live_objects()
    })
    .join()
    .unwrap()
}

fn run(vm: &mut Vm, src: &str) {
    let source = SourceFile::new("<bridge retention>".into(), src.to_owned());
    let (tokens, diagnostics) = Lexer::new(&source).tokenize();
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    let (program, diagnostics) = Parser::new(&tokens, &source).parse_program();
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    vm.run(compile_program(&program).unwrap()).unwrap();
}

#[test]
fn deleted_generators_release_suspended_locals() {
    let [control, direct, nested] = ["ноль", "г", "{итератор: г}"].map(|stored| {
        count_after_gc(format!(
            r#"
            пиздюли создать(н) {{
                гыы данные = [н];
                поебалу н;
                поебалу данные[0];
            }}
            гыы м = Карта();
            го (гыы и = 0; и < 1000; и++) {{
                гыы г = создать(и);
                г.следующий();
                м.поставить(0, {stored});
                м.удалить(0);
            }}
            "#
        ))
    });
    assert_eq!([direct, nested], [control, control]);
}

#[test]
fn retained_generators_resume_and_preserve_key_identity() {
    let mut vm = Vm::new();
    run(
        &mut vm,
        r#"
        пиздюли числа(н) {
            гыы данные = [н, н + 1];
            поебалу данные[0];
            поебалу данные[1];
        }
        гыы м = Карта();
        йопта сохранить() {
            гыы г = числа(41);
            г.следующий();
            м.поставить(г, 7);
            м.поставить(0, г);
            м.поставить(1, Итератор.от(числа(99)));
        }
        сохранить();
    "#,
    );
    vm.collect_cycles();
    run(
        &mut vm,
        r#"
        гыы г = м.взять(0);
        вилкойвглаз (м.взять(г) !== 7 || г !== м.взять(0)) { кидай "потерян ключ"; }
        вилкойвглаз (г.следующий().значение !== 42) { кидай "потеряно состояние"; }
        вилкойвглаз (м.взять(1).следующий().значение !== 99) { кидай "потерян итератор"; }
    "#,
    );
}

#[test]
fn unreachable_callback_collection_cycles_are_collected() {
    for (collection, insert) in [("Карта()", "м.поставить(ф, ф)"), ("Набор()", "м.добавить(ф)")]
    {
        let count = count_after_gc(format!(
            r#"
            йопта цикл(и) {{
                гыы м = {collection};
                гыы данные = [и];
                гыы ф = () => м.размер + данные[0];
                {insert};
            }}
            го (гыы и = 0; и < 1000; и++) {{ цикл(и); }}
        "#
        ));
        assert_eq!(count, 0, "{collection} retained unreachable callback captures");
    }
}

#[test]
fn reachable_callback_collection_cycles_survive_gc() {
    let mut vm = Vm::new();
    run(
        &mut vm,
        r#"
        йопта создать() {
            гыы м = Карта();
            гыы данные = [41];
            м.поставить(0, () => м.размер + данные[0]);
            отвечаю () => м.взять(0)();
        }
        гыы вызов = создать();
    "#,
    );
    vm.collect_cycles();
    run(&mut vm, r#"вилкойвглаз (вызов() !== 42) { кидай "потеряно замыкание"; }"#);
}
