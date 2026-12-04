// ``include "led.v";
`default_nettype none
`timescale 1ns/1ns // time unit and precision

module tb_led();
wire led;
reg key;

initial begin
	key <= 1'b1;
	#200
	key <= 1'b0;
	#500
	key <= 1'b1;
	#1200
	key <= 1'b0;

end

led u_led(.*);


endmodule
