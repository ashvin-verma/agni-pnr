// 8-bit shift register, serial in, parallel out
module shift8(
    input clk,
    input rst,
    input din,
    output reg [7:0] q
);
    always @(posedge clk)
        if (rst) q <= 8'd0;
        else     q <= {q[6:0], din};
endmodule
