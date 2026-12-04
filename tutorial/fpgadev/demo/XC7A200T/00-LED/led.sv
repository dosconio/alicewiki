module led (
	output led,
	input key
);

assign led = ~key;

endmodule
