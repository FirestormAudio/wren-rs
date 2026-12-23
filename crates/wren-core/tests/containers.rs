//! Lists and maps in the slot API.

use wren_core::{CWrenVm, WrenSlotApi, WrenType};

fn vm() -> CWrenVm {
    let mut vm = CWrenVm::new(|_| {});
    vm.interpret("main", "class Show {\n  static show(x) { x.toString }\n}")
        .unwrap();
    vm
}

/// The value in `slot` as Wren shows it.
fn show(vm: &CWrenVm, slot: usize) -> String {
    let value = vm.get_slot_handle(slot);
    let method = vm.make_call_handle("show(_)");
    vm.get_variable("main", "Show", 0).unwrap();
    // SAFETY: both handles are from this VM and are released once, below.
    unsafe {
        vm.set_slot_handle(1, value);
        vm.call(method).unwrap();
        vm.release_handle(value);
        vm.release_handle(method);
    }
    vm.get_slot_string(0).unwrap()
}

#[test]
fn builds_and_changes_lists() {
    let vm = vm();
    vm.set_slot_new_list(1);
    for (index, value) in [(0, 1.0), (1, 3.0), (1, 2.0)] {
        vm.set_slot_double(2, value);
        vm.insert_in_list(1, index, 2).unwrap();
    }
    vm.set_slot_string(2, "last");
    vm.set_list_element(1, 2, 2).unwrap();

    assert!(vm.set_list_element(1, 3, 2).is_err());
    assert!(vm.insert_in_list(1, 4, 2).is_err());
    assert!(vm.insert_in_list(2, 0, 1).is_err());
    assert!(vm.insert_in_list(9, 0, 1).is_err());
    assert_eq!(vm.get_list_count(1).unwrap(), 3);
    assert_eq!(show(&vm, 1), "[1, 2, last]");
}

#[test]
fn builds_and_changes_maps() {
    let vm = vm();
    vm.set_slot_new_map(1);
    vm.set_slot_string(2, "a");
    vm.set_slot_double(3, 1.0);
    vm.set_map_value(1, 2, 3).unwrap();
    vm.set_slot_null(3);
    vm.set_map_value(1, 3, 2).unwrap();
    assert_eq!(vm.get_map_count(1).unwrap(), 2);

    assert!(vm.map_contains_key(1, 2).unwrap());
    vm.get_map_value(1, 2, 4).unwrap();
    assert_eq!(vm.get_slot_double(4).unwrap(), 1.0);

    vm.remove_map_value(1, 2, 5).unwrap();
    assert_eq!(vm.get_slot_double(5).unwrap(), 1.0);
    assert!(!vm.map_contains_key(1, 2).unwrap());
    vm.get_map_value(1, 2, 4).unwrap();
    assert!(vm.is_slot_null(4));
    vm.remove_map_value(1, 2, 5).unwrap();
    assert!(vm.is_slot_null(5));
    assert_eq!(show(&vm, 1), "{null: a}");
}

type Operation = fn(&CWrenVm, usize, usize) -> bool;

#[test]
fn map_operations_check_their_slots() {
    let vm = vm();
    vm.set_slot_new_map(0);
    vm.set_slot_new_list(1);
    vm.set_slot_double(2, 1.0);
    let operations: [Operation; 4] = [
        |vm, map, key| vm.map_contains_key(map, key).is_err(),
        |vm, map, key| vm.get_map_value(map, key, 3).is_err(),
        |vm, map, key| vm.set_map_value(map, key, 2).is_err(),
        |vm, map, key| vm.remove_map_value(map, key, 3).is_err(),
    ];
    for fails in operations {
        assert!(fails(&vm, 0, 1), "a list cannot be a key");
        assert!(fails(&vm, 1, 2), "a list is not a map");
        assert!(fails(&vm, 0, 99), "the slot does not exist");
        assert!(fails(&vm, 99, 2), "the slot does not exist");
        assert!(!fails(&vm, 0, 2));
    }
    assert!(vm.get_map_count(1).is_err());
    assert_eq!(vm.get_slot_type(0), WrenType::Map);
}

#[test]
fn large_containers_survive_garbage_collection() {
    let vm = vm();
    vm.set_slot_new_list(1);
    vm.set_slot_new_map(2);
    for i in 0..20_000 {
        vm.set_slot_string(3, &format!("a rather long string, number {i}"));
        vm.insert_in_list(1, i, 3).unwrap();
        vm.set_map_value(2, 3, 3).unwrap();
    }
    for i in [0, 9_999, 19_999] {
        vm.get_list_element(1, i, 3).unwrap();
        vm.get_map_value(2, 3, 4).unwrap();
        let expected = format!("a rather long string, number {i}");
        assert_eq!(vm.get_slot_string(4).unwrap(), expected);
    }
}

#[test]
fn has_module_and_variable() {
    let vm = vm();
    assert!(vm.has_module("main"));
    assert!(!vm.has_module("other"));
    assert!(vm.has_variable("main", "Show"));
    assert!(!vm.has_variable("main", "Hide"));
    assert!(!vm.has_variable("other", "Show"));
    assert!(!vm.has_module("ma\0in"));
}
