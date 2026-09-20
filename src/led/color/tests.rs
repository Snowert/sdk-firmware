use super::Color;

#[test]
fn colors_support_constants_and_all_input_forms() {
	assert_eq!(Color::BLACK.red, 0);
	assert_eq!(Color::WHITE.blue, 255);
	assert_eq!(Color::from_rgb(1, 2, 3).green, 2);
	assert_eq!(Color::from((4, 5, 6)), Color::from_rgb(4, 5, 6));
	assert_eq!(Color::from([7, 8, 9]), Color::from_rgb(7, 8, 9));
	assert_eq!(Color::from(0x12_34_56), Color::from_rgb(0x12, 0x34, 0x56));
	assert_eq!(Color::from("red"), Color::RED);
	assert_eq!(Color::from("#0af"), Color::from_rgb(0, 170, 255));
	assert_eq!(Color::from("0x12ABef"), Color::from_rgb(0x12, 0xab, 0xef));
	assert_eq!(Color::from("not-a-color"), Color::BLACK);
}

#[test]
fn colors_find_the_closest_ral_name() {
	let table = "RAL,RGB,HEX,CMYK,LRV,English\nRAL 9005,14-14-16,#0E0E10,13-13-0-94,4.22,Jet black\nRAL 3020,187-31-17,#BB1F11,0-83-91-27,14.16,Traffic red";

	assert_eq!(
		Color::from_rgb(15, 15, 15).ral_name(table),
		Some("Jet black")
	);
	assert_eq!(
		Color::from_rgb(187, 31, 17).ral_name(table),
		Some("Traffic red")
	);
	assert_eq!(Color::from_rgb(0, 255, 0).ral_name(table), None);
}
