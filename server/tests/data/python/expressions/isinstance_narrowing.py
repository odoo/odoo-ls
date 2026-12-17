class Animal:
    def speak(self):
        pass


class Dog(Animal):
    def bark(self):
        pass


class Cat(Animal):
    def meow(self):
        pass


class Other:
    def unrelated(self):
        pass


def get_animal() -> Animal:
    pass


def basic_if(animal: Animal):
    if isinstance(animal, Dog):
        animal


def narrowing_ends_after_if(animal: Animal):
    if isinstance(animal, Dog):
        pass
    animal


def else_branch_not_narrowed_to_subtype(animal: Animal):
    if isinstance(animal, Dog):
        pass
    else:
        animal


def elif_chain(animal: Animal):
    if isinstance(animal, Dog):
        animal
    elif isinstance(animal, Cat):
        animal
    else:
        animal


def negative_guard_return(animal: Animal):
    if not isinstance(animal, Dog):
        return
    animal


def negative_guard_after_unrelated_conditions(animal: Animal, flag: bool, other: int):
    if flag:
        return
    elif other > 100:
        return
    elif not isinstance(animal, Dog):
        return
    animal


def negative_guard_with_non_exiting_branch(animal: Animal, flag: bool):
    if flag:
        pass
    elif not isinstance(animal, Dog):
        return
    animal


def negative_guard_not_the_last_condition(animal: Animal, other: int):
    if not isinstance(animal, Dog):
        return
    elif other > 100:
        return
    animal


def assert_narrows(animal: Animal):
    assert isinstance(animal, Dog)
    animal


def tuple_of_types(animal: Animal):
    if isinstance(animal, (Dog, Cat)):
        animal


def and_combined_condition(animal: Animal):
    if isinstance(animal, Dog) and animal.bark():
        animal


def reassignment_invalidates_narrowing(animal: Animal):
    if isinstance(animal, Dog):
        animal = get_animal()
        animal


def nested_isinstance(animal: Animal):
    if isinstance(animal, Animal):
        if isinstance(animal, Dog):
            animal


class Holder:
    def __init__(self):
        self.animal: Animal = get_animal()

    def narrows_attribute(self):
        if isinstance(self.animal, Dog):
            attr = self.animal
            attr


def while_condition(animal: Animal):
    while isinstance(animal, Dog):
        animal


def while_negative_guard(animal: Animal):
    while not isinstance(animal, Dog):
        animal = get_animal()
    animal


def while_negative_guard_with_else(animal: Animal):
    while not isinstance(animal, Dog):
        animal = get_animal()
    else:
        animal


def ternary_expression(animal: Animal):
    x = animal if isinstance(animal, Dog) else None
    x


def unrelated_type_check(animal: Animal):
    if isinstance(animal, Other):
        animal


def completion_first_statement(animal: Animal):
    if isinstance(animal, Dog):
        animal.


def completion_second_statement(animal: Animal):
    if isinstance(animal, Dog):
        pass
        animal.


def single_char_name(a: Animal):
    if isinstance(a, Dog):
        a


def break_in_loop(cond: bool):
    for i in [1, 2]:
        if cond:
            found = get_animal()
            break
    found


def and_chain_nested_or(flag: bool, other: bool):
    if flag and (other or (m := get_animal())):
        m


def colliding_narrowings(animal: Animal):
    if not isinstance(animal, Cat):
        assert isinstance(animal, Dog)
    animal


def explicit_else_of_negated_check(animal: Animal):
    if not isinstance(animal, Dog):
        pass
    else:
        animal


def one_liner_no_space(animal: Animal):
    if isinstance(animal, Dog):animal


def one_liner_semicolons(animal: Animal):
    if isinstance(animal, Dog):animal;animal


def one_liner_boolop_no_space(animal: Animal, flag: bool):
    if flag and isinstance(animal, Dog):animal


def one_liner_while(animal: Animal):
    while isinstance(animal, Dog):animal


def and_chain_check_last(animal: Animal, flag: bool):
    if flag and isinstance(animal, Dog):
        animal


def elif_and_chain_walrus(animal: Animal, cond: bool):
    if cond:
        pass
    elif (z := get_animal()) and isinstance(animal, Dog):
        animal
        z


# Module-level decoy for break_does_not_erase_variable_after_loop.
found = "MODULE_LEVEL_DECOY"


def unresolvable_type_name(animal: Animal):
    if isinstance(animal, NotDefinedAnywhere):
        animal


def while_and_chain(animal: Animal, flag: bool):
    while flag and isinstance(animal, Dog):
        animal


def one_liner_assert(animal: Animal):
    assert isinstance(animal, Dog);animal


def one_liner_assert_completion(animal: Animal):
    assert isinstance(animal, Dog);animal.


def get_cat() -> Cat:
    pass


def narrowing_collides_with_reassignment(animal: Animal):
    if isinstance(animal, Dog):
        animal = get_cat()
        animal


def or_negative_guard(animal: Animal, flag: bool):
    if not isinstance(animal, Dog) or flag:
        return
    animal


def or_operand_sees_previous_negation(animal: Animal, flag: bool):
    if not isinstance(animal, Dog) or animal:
        pass


def or_of_positive_checks_else(animal: Animal):
    if isinstance(animal, Dog) or isinstance(animal, Cat):
        pass
    else:
        animal


def or_of_positive_checks(animal: Animal):
    if isinstance(animal, Dog) or isinstance(animal, Cat):
        animal


def or_with_non_check_operand(animal: Animal, flag: bool):
    if isinstance(animal, Dog) or flag:
        animal


def or_on_different_names(animal: Animal, other: Animal):
    if isinstance(animal, Dog) or isinstance(other, Cat):
        animal


def and_of_negated_checks_else(animal: Animal):
    if not isinstance(animal, Dog) and not isinstance(animal, Cat):
        pass
    else:
        animal


def while_else_then_after(animal: Animal):
    while not isinstance(animal, Dog):
        pass
    else:
        animal
    animal


def while_else_sees_body_binding(animal: Animal):
    while not isinstance(animal, Dog):
        found = get_animal()
    else:
        found
        animal


def for_else_sees_body_binding():
    for i in [1, 2]:
        found = get_animal()
    else:
        found


def ternary_body_walrus(flag: bool):
    y = (m := get_animal()) if flag else None
    m


def ternary_test_walrus(flag: bool):
    y = 1 if (n := get_animal()) else 2
    n


def ternary_union(animal: Animal, flag: bool):
    x = animal if flag else get_cat()
    x


def ternary_orelse_of_negated(animal: Animal):
    x = None if not isinstance(animal, Dog) else animal
    x


def ternary_orelse_of_positive(animal: Animal):
    x = get_cat() if isinstance(animal, Dog) else animal
    x


def ternary_and_chain(animal: Animal, flag: bool):
    x = animal if flag and isinstance(animal, Dog) else None
    x


def nested_ternary_orelse(animal: Animal, flag: bool):
    x = 1 if flag else (animal if isinstance(animal, Dog) else 2)
    x


def nested_ternary_body(animal: Animal, flag: bool):
    x = (animal if isinstance(animal, Dog) else 2) if flag else 3
    x


def ternary_in_comprehension(animal: Animal, flag: bool):
    x = [animal if isinstance(animal, Dog) else 0 for i in [1, 2]]
    x


GLOBAL_ANIMAL: Animal = get_animal()


def narrow_global():
    if isinstance(GLOBAL_ANIMAL, Dog):
        GLOBAL_ANIMAL
    GLOBAL_ANIMAL


def narrowing_survives_a_nested_def(animal: Animal):
    if isinstance(animal, Dog):
        def inner():
            return animal
        animal


def narrow_in_try(animal: Animal):
    try:
        if isinstance(animal, Dog):
            animal
    except Exception:
        animal


def narrow_in_loop_body(animal: Animal):
    for i in [1, 2]:
        if isinstance(animal, Dog):
            animal
    animal



def while_break_reaches_after_loop(animal: Animal, flag: bool):
    while not isinstance(animal, Dog):
        if flag:
            break
    animal


def pep604_union(animal: Animal):
    if isinstance(animal, Dog | Cat):
        animal


def pep604_nested_in_tuple(animal: Animal):
    if isinstance(animal, (Dog, Cat | Other)):
        animal


def pep604_union_negated(animal: Animal, flag: bool):
    if not isinstance(animal, Dog | Cat):
        return
    animal


def break_in_nested_def():
    for i in [1, 2]:
        def inner(c):
            if c: pass
            if c: pass
            if c: pass
            if c: pass
            if c: pass
            break
        found = get_animal()
    found


def empty_tuple_check(animal: Animal):
    if isinstance(animal, ()):
        animal


def break_in_try(animal: Animal, flag: bool):
    while not isinstance(animal, Dog):
        try:
            if flag:
                break
        except Exception:
            pass
    animal


def for_target_narrowing(animals: Animal):
    for x in [get_animal()]:
        if isinstance(x, Dog):
            x
        x


def break_in_match_arm(animal: Animal, other: int):
    while not isinstance(animal, Dog):
        match other:
            case 1:
                break
            case _:
                pass
    animal


def walrus_target_not_narrowed(flag: bool):
    if isinstance(w := get_animal(), Dog):
        w
    w



class ClassBodyNarrowing:
    attr: Animal = get_animal()
    if isinstance(attr, Dog):
        attr
    attr


def possibly_unbound_narrowing(flag: bool):
    if flag:
        maybe = get_animal()
    if isinstance(maybe, Dog):
        maybe
    maybe


def elif_else_inherits_negations(animal: Animal, other: Animal):
    if not isinstance(animal, Dog):
        pass
    elif not isinstance(other, Cat):
        pass
    else:
        animal
        other


def continue_guard(animals, animal: Animal):
    for _ in animals:
        if not isinstance(animal, Dog):
            skipped = Cat()
            continue
        animal
    animal
    skipped


def break_guard(animal: Animal, n):
    while n:
        if isinstance(animal, Dog):
            broke = Cat()
            break
        animal
    animal
    broke


def demorgan_or_guard(animal: Animal):
    if not (isinstance(animal, Dog) or isinstance(animal, Cat)):
        return
    animal


def demorgan_and_else(animal: Animal, other: Animal):
    if not (isinstance(animal, Dog) and isinstance(other, Cat)):
        pass
    else:
        animal
        other


def doubled_negation(animal: Animal):
    if not not isinstance(animal, Dog):
        animal
    else:
        animal


def ternary_keeps_previous_binding(flag):
    value = Dog()
    value = value if flag else value
    value


def supertype_check_keeps_declared_type():
    pet = Dog()
    if isinstance(pet, Animal):
        pet


def unresolvable_check_keeps_declared_type(unknown_cls):
    pet = Dog()
    if isinstance(pet, unknown_cls):
        pet


def and_chain_narrows_to_the_most_derived(animal):
    if isinstance(animal, Dog) and isinstance(animal, Animal):
        animal


def and_chain_reversed_narrows_the_same(animal):
    if isinstance(animal, Animal) and isinstance(animal, Dog):
        animal


def and_chain_of_unrelated_classes_narrows_nothing(animal):
    if isinstance(animal, Dog) and isinstance(animal, Other):
        animal


def and_chain_with_a_union_keeps_both(animal):
    if isinstance(animal, (Dog, Cat)) and isinstance(animal, Animal):
        animal


def and_chain_of_unrelated_classes_reversed(animal):
    if isinstance(animal, Other) and isinstance(animal, Dog):
        animal


def mixed_bindings_keep_every_tag(animal, flag):
    if flag:
        animal = Animal()
    if isinstance(animal, Dog):
        animal


def guard_return_with_dead_code(animal: Animal):
    if not isinstance(animal, Dog):
        return
        pass
    animal


def guard_raise_with_dead_code(animal: Animal):
    if not isinstance(animal, Dog):
        raise ValueError("not a dog")
        pass
    animal


def guard_continue_with_dead_code(animal: Animal, items):
    for _ in items:
        if not isinstance(animal, Dog):
            continue
            pass
        animal


def supertype_check_keeps_a_literal_declared_type():
    flag = True
    if isinstance(flag, int):
        flag


def keyword_isinstance_call(animal: Animal):
    if isinstance(animal, Dog, foo=1):
        animal


def union_with_one_unknown_arm(animal: Animal, unknown_cls):
    if isinstance(animal, (Dog, unknown_cls)):
        animal


TUPLE_OF_CLASSES = (Dog, Cat)


def name_bound_to_a_tuple_of_classes(animal: Animal):
    if isinstance(animal, TUPLE_OF_CLASSES):
        animal


def check_does_not_reach_an_except_handler(animal: Animal):
    try:
        if not isinstance(animal, Dog):
            raise ValueError
    except ValueError:
        animal
    animal


def check_does_not_reach_a_finally(animal: Animal):
    try:
        if not isinstance(animal, Dog):
            return
    finally:
        animal


def binding_from_a_raising_branch_reaches_the_handler(flag):
    try:
        if flag:
            pet = Dog()
            raise ValueError
    except ValueError:
        pet


def checked_against_a_type_call(animal: Animal):
    if isinstance(animal, type(animal)):
        animal


def checked_against_a_type_parameter(animal: Animal, kind: type):
    if isinstance(animal, kind):
        animal


def union_then_supertype_keeps_the_narrower_arm(flag):
    pet = Dog() if flag else Other()
    if isinstance(pet, Animal):
        pet


def supertype_after_an_earlier_check_adds_nothing(animal):
    assert isinstance(animal, Dog)
    assert isinstance(animal, Animal)
    animal


def supertype_nested_in_an_earlier_check(animal: object):
    if isinstance(animal, Dog):
        if isinstance(animal, Animal):
            animal
